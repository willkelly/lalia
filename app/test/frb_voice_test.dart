// The voice screens on two real nodes. Real time, because their answers
// come from outside. Only the devices are invented.
import 'dart:async';
import 'dart:io';

import 'package:flutter/foundation.dart' show FlutterError;
import 'package:flutter/services.dart';
import 'package:flutter/widgets.dart' show Offset, SizedBox;
import 'package:flutter_test/flutter_test.dart';
import 'package:lalia/core/protocol.dart' show generalChannel;
import 'package:lalia/core/voice.dart';
import 'package:lalia/ui/ident.dart';
import 'package:lalia/ui/model.dart';
import 'package:lalia/ui/store.dart';

import 'support/app.dart';
import 'support/fonts.dart';
import 'support/profiles.dart';
import 'support/until.dart';
import 'support/voice_worker.dart';

void main() {
  // `until` pumps nothing, but the last chat opens only with a new frame.
  LiveTestWidgetsFlutterBinding.ensureInitialized().framePolicy =
      LiveTestWidgetsFlutterBindingFramePolicy.fullyLive;

  testWidgets(
    'join, talk by the key, leave, again and again',
    (tester) async {
      await loadFontsForPictures();
      final messenger = tester.binding.defaultBinaryMessenger;
      // Voice works all the same, and the log hears of it.
      const pictures = MethodChannel('lalia/pictures');
      messenger.setMockMethodCallHandler(
        pictures,
        (_) => throw PlatformException(code: 'broken'),
      );
      addTearDown(() => messenger.setMockMethodCallHandler(pictures, null));
      final reported = <Object>[];
      final report = FlutterError.onError;
      FlutterError.onError = (details) => reported.add(details.exception);
      final root = await Directory.systemTemp.createTemp('lalia-voice-');
      addTearDown(() => root.delete(recursive: true));
      final ada = await foundCore('${root.path}/ada', memberName: 'Ada');
      addTearDown(ada.close);
      final bob = await joinCore(ada, '${root.path}/bob', memberName: 'Bob');
      addTearDown(bob.close);
      final sound = VoiceWorkers(messenger);
      addTearDown(sound.close);
      final sounds = StreamIterator(sound.opened);

      final other = Store(bob, clientId: 'bob');
      final store = await pumpApp(
        tester,
        core: ada,
        key: 'voice',
        size: const Size(1280, 800),
        disposeAtEnd: false,
      );
      Future<void> sees(bool Function(VoiceView voice) what) async {
        await until(store, (s) => s.voice != null && what(s.voice!));
        await tester.pumpAndSettle();
      }

      Future<void> join() async {
        await click(
          tester,
          await headerAction(tester, generalChannel.id, 'voice-join'),
        );
      }

      bool isIn(VoiceView v) => v.mine?.sound == VoiceSoundDto.running;
      bool isOut(VoiceView v) => v.mine == null;
      bool withBob(VoiceView v, {bool mic = false}) =>
          v.places[generalChannel.id]?.singleOrNull?.mic == mic;

      await sees(isOut);
      FlutterError.onError = report;
      expect(reported, everyElement(isA<PlatformException>()));
      expect(reported, isNotEmpty);
      await until(store, (s) => s.activeChat == generalChannel.id);
      await tester.pumpAndSettle();
      Future<void> says(bool sends) async {
        await sound.say('sending', [
          store.state.voice!.mine!.opening!.toInt(),
          sends,
        ]);
        await tester.pumpAndSettle();
      }

      void packet() => sound.packet(
        ada.opened.sessionId,
        store.state.voice!.mine!.join,
        ada.filmClock() - 20000,
      );

      Future<void> withdrawAndRetry() async {
        final before = store.state.voice!.mine!;
        final old = sounds.current;
        sound.fail(ada.opened.sessionId, before.join, 4);
        await sees((v) => v.mine?.mic == VoiceMicDto.off);
        final stopped = store.state.voice!.mine!;
        expect(stopped.join, before.join);
        expect(stopped.sound, VoiceSoundDto.running);
        expect(stopped.opening, isNull);
        expect(stopped.unheard, VoiceUnheardDto.refused);
        expect(find.textContaining('Sending'), findsNothing);
        expect(
          find.descendant(
            of: byId('voice-status'),
            matching: find.textContaining('Microphone not allowed'),
          ),
          findsOneWidget,
        );
        expect(
          find.text(
            'Your system does not let Lalia use the microphone. '
            'You hear the others, but they cannot hear you.',
          ),
          findsOneWidget,
        );

        if (store.state.voice!.way == VoiceWayDto.hold) {
          expect(withBob(store.state.voice!, mic: true), isTrue);
          await until(
            other,
            (s) => !s.voice!.places[generalChannel.id]!.single.mic,
          );
          await tester.sendKeyUpEvent(LogicalKeyboardKey.f9);
          await tester.sendKeyDownEvent(LogicalKeyboardKey.f9);
        } else {
          expect(find.byTooltip('Microphone not allowed'), findsOneWidget);
          await tester.tap(byId('voice:unmute'));
        }
        expect(await traceWait(sounds.moveNext()), isTrue);
        await sees((v) => v.mine?.mic == VoiceMicDto.opening);
        final fresh = store.state.voice!.mine!;
        expect(fresh.join, before.join);
        expect(fresh.opening, greaterThan(before.opening!));
        expect(fresh.unheard, isNull);
        expect(find.textContaining('Microphone not allowed'), findsNothing);

        // The old callback and the first block of the new request travel
        // down the same line, in that order.
        old(4);
        hear(sounds.current);
        await sees((v) => v.mine?.mic != VoiceMicDto.opening);
        expect(store.state.voice!.mine!.mic, VoiceMicDto.on_);
        expect(store.state.voice!.mine!.opening, fresh.opening);
        await sound.say('sending', [before.opening!.toInt(), true]);
        await tester.pumpAndSettle();
        expect(find.textContaining('Sending'), findsNothing);
        expect(find.textContaining('Listening, not sending'), findsWidgets);
      }

      // Even before the first list, the default can open a microphone.
      expect(store.state.voice!.way, VoiceWayDto.speak);
      expect(
        find.byTooltip(
          'Join voice. If you have a microphone, it turns on. '
          'It sends when you speak.',
        ),
        findsOne,
      );
      expect(find.byTooltip(RegExp('with your microphone on')), findsNothing);
      await join();
      expect(await traceWait(sounds.moveNext()), isTrue);
      await sees((v) => v.mine?.mic == VoiceMicDto.opening);
      expect(find.textContaining('Mic starting, not sending'), findsWidgets);
      hear(sounds.current);
      await sees((v) => v.mine?.mic == VoiceMicDto.on_);
      expect(find.textContaining('Listening, not sending'), findsWidgets);
      await withdrawAndRetry();
      await says(true);
      expect(find.textContaining('Sending'), findsNothing);
      for (var i = 0; i < 50; i++) {
        packet();
      }
      await sees((v) => v.mine?.outgoing == VoiceOutgoingDto.alone);
      expect(find.textContaining('Mic open · Nobody else here'), findsWidgets);
      await says(false);
      expect(find.textContaining('Sending'), findsNothing);
      // The talk key has no part in this.
      await tester.sendKeyEvent(LogicalKeyboardKey.f9);
      await tester.tap(find.byTooltip('Mute'));
      await sees((v) => v.mine?.mic == VoiceMicDto.off && v.muted);
      await tester.tap(byId('voice:leave'));
      await sees(isOut);
      expect(find.byTooltip(RegExp('You join muted')), findsOne);
      await join();
      await sees(isIn);
      expect(store.state.voice!.mine!.mic, VoiceMicDto.off);
      await tester.tap(find.byTooltip('Unmute'));
      expect(await traceWait(sounds.moveNext()), isTrue);
      hear(sounds.current);
      await sees((v) => v.mine?.mic == VoiceMicDto.on_);
      // Another way closes it, and from there on only a press opens it.
      await tester.tap(find.byTooltip('Voice settings'));
      await tester.pumpAndSettle();
      await tester.tap(find.text('Push to talk'));
      await sees(
        (v) => v.way == VoiceWayDto.hold && v.mine?.mic == VoiceMicDto.off,
      );
      await tester.tap(find.byTooltip('Voice settings'));
      await tester.tap(byId('voice:leave'));
      await sees(isOut);
      await traceWait(sound.ended());
      other.dispatch(const DoVoice(ChooseWay(VoiceWayDto.hold)));
      await until(other, (s) => s.voice?.way == VoiceWayDto.hold);

      expect(sound.running, 0);
      for (var round = 0; round < 3; round++) {
        await join();
        await sees(isIn);
        expect(find.textContaining('Waiting for others'), findsOneWidget);
        expect(sound.running, 1, reason: 'one worker took both lines');
        await tester.sendKeyDownEvent(LogicalKeyboardKey.f9);
        // Its stream is open, and no sound has come.
        expect(await traceWait(sounds.moveNext()), isTrue);
        await sees((v) => v.mine!.mic != VoiceMicDto.off);
        expect(find.textContaining('Mic starting'), findsWidgets);
        expect(find.textContaining('Sending'), findsNothing);
        hear(sounds.current);
        await sees((v) => v.mine!.mic == VoiceMicDto.on_);
        await says(true);
        expect(find.textContaining('Sending'), findsNothing);
        expect(find.textContaining('Listening, not sending'), findsWidgets);
        await tester.sendKeyUpEvent(LogicalKeyboardKey.f9);
        await sees((v) => v.mine!.mic == VoiceMicDto.off);
        expect(find.textContaining('Sending'), findsNothing);
        await tester.tap(byId('voice:leave'));
        await sees(isOut);
        await traceWait(sound.ended());
        expect(sound.running, 0, reason: 'after round $round');
      }

      // Without a runner the app refuses the lines, and the core says
      // that the sound has failed.
      sound.present = false;
      await join();
      await sees((v) => v.mine == null && v.notice != null);
      expect(find.text(noVoiceWords), findsOneWidget);
      expect(find.textContaining('The sound stopped'), findsNothing);
      expect(find.byTooltip(RegExp('^Join voice')), findsNothing);
      expect(sound.running, 0);
      sound.present = true;
      store.dispatch(DoVoice(JoinVoice(generalChannel.id)));
      await sees(isIn);
      await tester.tap(byId('voice:leave'));
      await sees(isOut);

      // With somebody else, who is seen before I join.
      other.dispatch(DoVoice(JoinVoice(generalChannel.id)));
      await sees(withBob);
      expect(find.text('Bob'), findsOneWidget);
      await picture(tester, 'voice-ui-somebody-is-there');
      await join();
      await sees((v) => isIn(v) && withBob(v));
      await until(other, (s) => s.voice?.mine?.sound == VoiceSoundDto.running);
      final press = HoldPress(
        other.state.voice!.mine!.join,
        1,
        HoldSource.key,
        1,
      );
      other.dispatch(DoVoice(Talk(press)));
      expect(await traceWait(sounds.moveNext()), isTrue);
      expect(find.text('Bob'), findsOneWidget);
      hear(sounds.current);
      await sees((v) => withBob(v, mic: true));
      expect(find.text('Bob'), findsOneWidget);
      await tester.sendKeyDownEvent(LogicalKeyboardKey.f9);
      expect(await traceWait(sounds.moveNext()), isTrue);
      hear(sounds.current);
      await sees((v) => v.mine!.mic == VoiceMicDto.on_);
      await until(other, (s) => s.voice!.places[generalChannel.id]!.single.mic);
      await picture(tester, 'voice-ui-both-talk');
      await says(true);
      expect(find.textContaining('Sending'), findsNothing);
      packet();
      await sees((v) => v.mine?.outgoing == VoiceOutgoingDto.sending);
      expect(find.textContaining('Sending'), findsWidgets);
      await withdrawAndRetry();
      await says(true);
      expect(find.textContaining('Sending'), findsNothing);
      packet();
      await sees((v) => v.mine?.outgoing == VoiceOutgoingDto.sending);
      expect(find.textContaining('Sending'), findsWidgets);
      await until(other, (s) => s.voice!.places[generalChannel.id]!.single.mic);
      await tester.sendKeyUpEvent(LogicalKeyboardKey.f9);
      await until(
        other,
        (s) => !s.voice!.places[generalChannel.id]!.single.mic,
      );
      await click(tester, byId('voice:people'));
      await tester.pumpAndSettle();
      await picture(tester, 'voice-ui-people');
      await click(tester, byId('voice:people'));

      // My own place for Bob outlasts the call.
      final bobId = bob.opened.memberIdHex;
      VoicePersonDto seen() =>
          store.state.voice!.places[generalChannel.id]!.single;
      expect((seen().place, seen().ownPlace), (0, false));
      await tester.tap(find.byTooltip('Voice settings'));
      await tester.pumpAndSettle();
      await tester.ensureVisible(find.text('Places'));
      await tester.pumpAndSettle();
      await tester.tap(find.text('Places'));
      await tester.pumpAndSettle();
      await tester.drag(
        byId(ident('voice-spot', bobId)),
        const Offset(-600, 0),
      );
      await sees((_) => seen().place == -90 && seen().ownPlace);
      expect(find.textContaining('90° left · Own place'), findsOneWidget);
      await picture(tester, 'voice-ui-places');
      await tester.tap(find.byTooltip('Voice settings'));
      await tester.pumpAndSettle();

      await tester.tap(byId('voice:leave'));
      await sees(isOut);
      await join();
      await sees((v) => isIn(v) && withBob(v, mic: true));
      expect((seen().place, seen().ownPlace), (-90, true));
      store.dispatch(const DoVoice(ResetPlaces()));
      await sees((_) => !seen().ownPlace);
      expect(seen().place, 0);
      await tester.tap(byId('voice:leave'));
      await sees(isOut);

      // Closing while in voice.
      await join();
      await sees(isIn);
      expect(await store.requestExit(), isTrue);
      await until(other, (s) => s.voice!.places.isEmpty);
      expect(await other.requestExit(), isTrue);
      await traceWait(sound.ended());
      await tester.pumpAndSettle();
      await tester.pumpWidget(const SizedBox());
    },
    variant: TargetPlatformVariant.only(TargetPlatform.linux),
  );
}
