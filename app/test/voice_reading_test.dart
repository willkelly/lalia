// The core between the bridge and the screens when the bridge fails. No real
// session fails on demand, so the bridge is a script here.
import 'dart:async';

import 'package:flutter_test/flutter_test.dart';
import 'package:lalia/core/frb/api.dart';
import 'package:lalia/core/frb/api/voice.dart';
import 'package:lalia/core/frb/frb_generated.dart';
import 'package:lalia/core/frb_core.dart';
import 'package:lalia/core/voice.dart';

class _Bridge implements RustLibApi {
  final frames = <Completer<VoiceFrameDto?>>[];
  var closed = Completer<SessionFrameDto?>();
  final asked = <String>[];
  final refused = <(BigInt, BigInt)>[];
  var gone = false;

  @override
  void crateApiVoiceRefuseVoice({
    required BigInt sessionId,
    required BigInt join,
  }) => refused.add((sessionId, join));

  @override
  dynamic noSuchMethod(Invocation call) {
    final name = '${call.memberName}';
    if (name.contains('NextVoice')) {
      asked.add('next ${call.namedArguments[#lastNumber]}');
      frames.add(Completer());
      return frames.last.future;
    }
    if (name.contains('DoLeaveVoice')) {
      asked.add('leave');
      if (gone) throw StateError('unknown session');
      return null;
    }
    if (name.contains('NextFrame')) return closed.future;
    if (name.contains('OpenLocalSession')) {
      return Future.value(
        SessionOpenDto(
          sessionId: BigInt.one,
          defaultChatIdHex: '',
          localEndpoint: '1' * 64,
          memberIdHex: '2' * 64,
          deviceIdHex: '1' * 64,
          networkIdHex: '0' * 64,
          serviceSignerHex: '',
        ),
      );
    }
    if (name.contains('CloseSession')) {
      closed.complete(null);
      return Future<void>.value();
    }
    if (name.contains('Show') || name.contains('DoStartFolders')) {
      return Future<void>.value();
    }
    return super.noSuchMethod(call);
  }
}

VoiceFrameDto _frame(int number, {bool mine = false}) => VoiceFrameDto(
  number: BigInt.from(number),
  mine: mine
      ? MyVoiceDto(
          join: BigInt.from(7),
          chatIdHex: 'a' * 64,
          mic: VoiceMicDto.on_,
          outgoing: VoiceOutgoingDto.quiet,
          opening: null,
          unheard: null,
          muted: false,
          sound: VoiceSoundDto.running,
        )
      : null,
  places: const [],
  way: VoiceWayDto.speak,
  muted: false,
);

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();
  final bridge = _Bridge();
  setUpAll(() => RustLib.initMock(api: bridge));
  // An absent runner answers with an empty message. Give that answer here:
  // pumping the Dart queue cannot wait for a reply from the engine thread.
  final messenger =
      TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger;
  const channel = 'lalia/voice';
  setUp(() => messenger.setMockMessageHandler(channel, (_) async => null));
  tearDown(() => messenger.setMockMessageHandler(channel, null));

  for (final gone in [false, true]) {
    test('voice that cannot be read is left, and can be read again'
        '${gone ? ', also when leaving fails' : ''}', () async {
      bridge
        ..closed = Completer()
        ..frames.clear()
        ..asked.clear()
        ..refused.clear()
        ..gone = gone;
      final core = await FrbCore.openLocal(dataDir: 'none');
      final told = <Object>[];
      core.voice.listen(
        (view) => told.add(
          view.mine == null
              ? 'out'
              : view.hasWorker
              ? 'in'
              : 'no worker',
        ),
        onError: told.add,
        onDone: () => told.add('end'),
      );
      // Even without a runner the reader keeps listening for the next frame.
      bridge.frames.last.complete(_frame(1));
      await pumpEventQueue();
      expect(told, ['out']);
      expect(bridge.asked, ['next 0', 'next 1']);
      bridge.frames.last.complete(_frame(3, mine: true));
      await pumpEventQueue();
      expect(bridge.refused, [(BigInt.one, BigInt.from(7))]);
      final broken = StateError('broken');
      bridge.frames.last.completeError(broken);
      await pumpEventQueue();
      expect(told, ['out', 'in', 'no worker', broken]);
      expect(bridge.asked, ['next 0', 'next 1', 'next 3', 'leave']);
      core.doVoice(const ReadVoiceAgain());
      await pumpEventQueue();
      // Whatever number comes now, it is news.
      expect(bridge.asked.last, 'next 0');
      bridge.frames.last.complete(_frame(3));
      await pumpEventQueue();
      expect(told, ['out', 'in', 'no worker', broken, 'out']);
      // Closing does not wait for somebody to try again.
      bridge.frames.last.completeError(broken);
      await pumpEventQueue();
      var closed = false;
      unawaited(core.close().then((_) => closed = true));
      await pumpEventQueue();
      expect(closed, isTrue, reason: 'closing waits for somebody');
      expect(told, ['out', 'in', 'no worker', broken, 'out', broken, 'end']);
    });
  }

  test(
    'voice that fails while the core closes does not keep it open',
    () async {
      bridge
        ..closed = Completer()
        ..frames.clear()
        ..asked.clear()
        ..gone = true;
      final core = await FrbCore.openLocal(dataDir: 'none');
      final told = <String>[];
      core.voice.listen(
        (_) {},
        onError: (Object _) => told.add('failed'),
        onDone: () => told.add('end'),
      );
      var closed = false;
      unawaited(core.close().then((_) => closed = true));
      // Its last answer was on the way already.
      bridge.frames.last.completeError(StateError('broken'));
      await pumpEventQueue();
      expect(closed, isTrue, reason: 'closing waits for somebody');
      expect(told, ['end'], reason: 'nobody can do anything about it');
    },
  );
}
