// The sound worker without devices, for tests on real nodes.
import 'dart:async';
import 'dart:ffi';
import 'dart:io';

import 'package:ffi/ffi.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';

// backend/voice/line.h. Only this test plays the runner's part in Dart.
typedef _Bytes = IntPtr Function(Pointer<Void>, Pointer<Uint8>, UintPtr);
typedef _Transfer = int Function(Pointer<Void>, Pointer<Uint8>, int);
typedef _Wake = Void Function(Pointer<Void>);
typedef _Wakes =
    Void Function(Pointer<Void>, Pointer<NativeFunction<_Wake>>, Pointer<Void>);

final class _Line extends Struct {
  external Pointer<Void> end;
  external Pointer<NativeFunction<_Bytes>> read;
  external Pointer<NativeFunction<_Bytes>> write;
  external Pointer<NativeFunction<_Wakes>> wakes;
  external Pointer<NativeFunction<_Wake>> again;
  external Pointer<NativeFunction<_Wake>> stop;
  external Pointer<NativeFunction<_Wake>> drop;
}

final _take =
    DynamicLibrary.open(
      Platform.environment['LALIA_API_LIB'] ??
          '../target/debug/liblalia_api.so',
    ).lookupFunction<
      Bool Function(Uint64, Uint64, Pointer<_Line>),
      bool Function(int, int, Pointer<_Line>)
    >('lalia_take_voice');

/// An open microphone, waiting for [hear].
typedef Sound = void Function(int state);
void hear(Sound sound) => sound(2);

/// Like `voice_run`: ready at once, opens the microphone when asked, and
/// ends with its lines. The wake can come from any thread.
class _Worker {
  _Worker(this.lines, this.opened) {
    final control = lines.ref;
    control.wakes
        .asFunction<
          void Function(
            Pointer<Void>,
            Pointer<NativeFunction<_Wake>>,
            Pointer<Void>,
          )
        >()(control.end, wake.nativeFunction, nullptr);
  }

  final Pointer<_Line> lines;
  final void Function(Sound) opened;
  Sound? newest;
  final done = Completer<void>();
  late final wake = NativeCallable<_Wake>.listener(
    (Pointer<Void> _) => _pump(),
  );
  final buffer = calloc<Uint8>(2048);
  final pending = <int>[];

  void _say(int tag, Uint8List join, List<int> fields) {
    if (done.isCompleted) return;
    final frame = [0, 9 + fields.length, tag, ...join, ...fields];
    buffer.asTypedList(2048).setAll(0, frame);
    final lane = lines[tag == 33 ? 1 : 0];
    final write = lane.write.asFunction<_Transfer>();
    final count = write(lane.end, buffer, frame.length);
    if (count == 0) return close();
    expectSync(count, frame.length);
  }

  void packet(int firstUs) {
    final fields = ByteData(8 + 8 + 4 + 40)
      ..setInt64(8, firstUs)
      ..setUint32(16, _sequence++);
    final bytes = fields.buffer.asUint8List()..setAll(0, _request);
    _say(33, _join, bytes);
  }

  late Uint8List _join, _request;
  int _sequence = 0;

  void _pump() {
    // Another wake may already have been queued when the worker ended.
    if (done.isCompleted) return;
    final control = lines.ref;
    final read = control.read.asFunction<_Transfer>();
    while (!done.isCompleted) {
      final count = read(control.end, buffer, 2048);
      if (count == 0) return close();
      if (count < 0) return;
      pending.addAll(buffer.asTypedList(count));
      while (!done.isCompleted && pending.length >= 2) {
        final end = 2 + (pending[0] << 8 | pending[1]);
        if (pending.length < end) break;
        final frame = Uint8List.fromList(pending.sublist(2, end));
        pending.removeRange(0, end);
        final join = frame.sublist(1, 9);
        switch (frame[0]) {
          case 1:
            _say(16, join, [...Uint8List(16), 1]);
          case 2:
            _say(17, join, [...frame.sublist(9, 17), 1]);
          case 3 when frame.last == 1:
            final request = frame.sublist(9, 17);
            _join = join;
            _request = request;
            void sound(int state) => _say(17, join, [...request, state]);
            newest = sound;
            opened(sound);
        }
      }
    }
  }

  void close() {
    if (done.isCompleted) return;
    done.complete();
    for (var i = 0; i < 2; i++) {
      final line = lines[i];
      // Dropping the end also unregisters the wake.
      line.drop.asFunction<void Function(Pointer<Void>)>()(line.end);
    }
    wake.close();
    calloc.free(buffer);
    calloc.free(lines);
  }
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
      if (call.method == 'tryStrong') retries.add(call.arguments);
      if (call case MethodCall(
        method: 'joined',
        arguments: [final int session, final int join],
      )) {
        final lines = calloc<_Line>(2);
        if (!_take(session, join, lines)) {
          calloc.free(lines);
          return _runner.codec.encodeSuccessEnvelope(false);
        }
        final key = (session, join);
        final worker = _Worker(lines, _opened.add);
        _running[key] = worker;
        unawaited(worker.done.future.whenComplete(() => _running.remove(key)));
      }
      return _runner.codec.encodeSuccessEnvelope(true);
    });
  }

  static const _runner = MethodChannel('lalia/voice');
  final TestDefaultBinaryMessenger _messenger;
  final _opened = StreamController<Sound>();
  final _running = <(int, int), _Worker>{};

  /// Which effects the app asked for last, in the order of the worker.
  List<bool>? effects;
  final retries = <Object?>[];

  /// Whether the app has a runner at all.
  var present = true;

  Stream<Sound> get opened => _opened.stream;
  int get running => _running.length;

  /// The open microphone of [join] ends, for a reason of the worker's own.
  void fail(BigInt session, BigInt join, int why) =>
      _running[(session.toInt(), join.toInt())]!.newest!(why);

  /// On the media line of this join, independently of the window's signs.
  void packet(BigInt session, BigInt join, int firstUs) =>
      _running[(session.toInt(), join.toInt())]!.packet(firstUs);

  /// What the runner says to the app.
  Future<void> say(String what, List<Object?> list) =>
      _messenger.handlePlatformMessage(
        _runner.name,
        _runner.codec.encodeMethodCall(MethodCall(what, list)),
        null,
      );

  Future<void> ended() =>
      Future.wait([for (final w in _running.values) w.done.future]);

  void close() {
    _messenger.setMockMessageHandler(_runner.name, null);
    for (final worker in _running.values) {
      worker.close();
    }
    unawaited(_opened.close());
  }
}
