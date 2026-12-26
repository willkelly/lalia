// The sound worker without devices, for tests on real nodes.
import 'dart:async';
import 'dart:ffi';
import 'dart:isolate';

import 'package:ffi/ffi.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';

final class _Poll extends Struct {
  @Int32()
  external int fd;
  @Int16()
  external int events;
  @Int16()
  external int revents;
}

/// The word that an open microphone runs, and the socket it goes to.
typedef Sound = (int, Uint8List);

/// Like `voice_run`, without devices: is ready at once, opens the microphone
/// when asked, and ends with its sockets. It runs only when
/// the test says so by [hear]. Stands in an isolate of its own, because it
/// waits.
void _worker((int, int) sockets, SendPort open) {
  final c = DynamicLibrary.process();
  final poll = c
      .lookupFunction<
        Int32 Function(Pointer<_Poll>, UnsignedLong, Int32),
        int Function(Pointer<_Poll>, int, int)
      >('poll');
  final read = c
      .lookupFunction<
        IntPtr Function(Int32, Pointer<Uint8>, UintPtr),
        int Function(int, Pointer<Uint8>, int)
      >('read');
  final write = c
      .lookupFunction<
        IntPtr Function(Int32, Pointer<Uint8>, UintPtr),
        int Function(int, Pointer<Uint8>, int)
      >('write');
  final close = c.lookupFunction<Int32 Function(Int32), int Function(int)>(
    'close',
  );
  final (control, packets) = sockets;
  using((arena) {
    final wait = arena<_Poll>()
      ..ref.fd = control
      ..ref.events = 1;
    final buffer = arena<Uint8>(2048);

    /// Null at the end. A frame is written at once, so it comes at once.
    Uint8List? next(int size) {
      // A signal interrupts it: Dart's profiler sends them.
      while (poll(wait, 1, -1) != 1) {}
      if (read(control, buffer, size) != size) return null;
      return Uint8List.fromList(buffer.asTypedList(size));
    }

    void say(int tag, Uint8List join, List<int> fields) {
      final frame = [0, 9 + fields.length, tag, ...join, ...fields];
      buffer.asTypedList(2048).setAll(0, frame);
      write(control, buffer, frame.length);
    }

    while (true) {
      final prefix = next(2);
      if (prefix == null) break;
      final frame = next(prefix[0] << 8 | prefix[1]);
      if (frame == null) break;
      final join = frame.sublist(1, 9);
      switch (frame[0]) {
        case 1:
          say(16, join, [...Uint8List(16), 1]);
        case 2:
          say(17, join, [...frame.sublist(9, 17), 1]);
        case 3 when frame.last == 1:
          final request = frame.sublist(9, 17);
          open.send((
            control,
            Uint8List.fromList([0, 9 + 9, 17, ...join, ...request, 2]),
          ));
      }
    }
  });
  close(control);
  close(packets);
}

/// On its own, because the closure is sent with all that it can see.
Future<void> _start((int, int) sockets, SendPort open) =>
    Isolate.run(() => _worker(sockets, open));

/// An open microphone gives its first sound.
void hear(Sound sound) {
  final (socket, word) = sound;
  final write = DynamicLibrary.process()
      .lookupFunction<
        IntPtr Function(Int32, Pointer<Uint8>, UintPtr),
        int Function(int, Pointer<Uint8>, int)
      >('write');
  using((arena) {
    final bytes = arena<Uint8>(word.length);
    bytes.asTypedList(word.length).setAll(0, word);
    expect(write(socket, bytes, word.length), word.length);
  });
}

/// The runner of this process: a worker for each join, of every node in it.
class VoiceWorkers {
  VoiceWorkers(this._messenger) {
    _messenger.setMockMessageHandler(_runner.name, (data) async {
      final call = _runner.codec.decodeMethodCall(data);
      if (!present) return null;
      if (call.method == 'effects') {
        effects = [for (final on in call.arguments as List) on as bool];
      }
      if (call case MethodCall(
        method: 'joined',
        arguments: [final int control, final int packets],
      )) {
        final worker = _start((control, packets), _opened.sendPort);
        _running.add(worker);
        unawaited(worker.whenComplete(() => _running.remove(worker)));
      }
      return _runner.codec.encodeSuccessEnvelope(true);
    });
  }

  static const _runner = MethodChannel('lalia/voice');
  final TestDefaultBinaryMessenger _messenger;
  final _opened = ReceivePort();
  final _running = <Future<void>>{};

  /// Which effects the app asked for last, in the order of the worker.
  List<bool>? effects;

  /// Whether the app has a runner at all.
  var present = true;

  /// Each microphone that is opened. It waits for [hear].
  late final Stream<Sound> opened = _opened.cast<Sound>().map((sound) {
    _newest[_join(sound)] = sound;
    return sound;
  });

  /// The newest opening of each join.
  final _newest = <BigInt, Sound>{};
  static BigInt _join(Sound sound) => sound.$2
      .sublist(3, 11)
      .fold(BigInt.zero, (n, byte) => n << 8 | BigInt.from(byte));

  /// The open microphone of [join] ends, for a reason of the worker's own.
  void fail(BigInt join, int why) {
    final (socket, word) = _newest[join]!;
    hear((socket, Uint8List.fromList(word)..last = why));
  }

  /// What the runner says to the app.
  Future<void> say(String what, List<Object?> list) =>
      _messenger.handlePlatformMessage(
        _runner.name,
        _runner.codec.encodeMethodCall(MethodCall(what, list)),
        null,
      );

  /// All that run now have ended with their sockets.
  Future<void> ended() => Future.wait([..._running]);

  void close() {
    _messenger.setMockMessageHandler(_runner.name, null);
    _opened.close();
  }
}
