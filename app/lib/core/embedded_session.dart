import 'dart:async';
import 'dart:collection';
import 'dart:convert';
import 'dart:ffi';
import 'dart:io';
import 'dart:isolate';
import 'dart:typed_data';

import 'package:ffi/ffi.dart';

import 'core.dart';

typedef _Post =
    Pointer<NativeFunction<Int8 Function(Int64, Pointer<Dart_CObject>)>>;
typedef _Handle = Pointer<Void>;
typedef _Start = _Handle Function(_Post, Int64, Uint8, Pointer<Uint8>, Size);
typedef _Send = Bool Function(_Handle, Pointer<Uint8>, Size);
typedef _Release = Void Function(_Handle);
typedef _Open = _Handle Function(_Post, int, int, Pointer<Uint8>, int);
typedef _Write = bool Function(_Handle, Pointer<Uint8>, int);

// Keep the library and its finalizer alive for the isolate's lifetime.
final _libraries = <String, _Bindings>{};

class _Bindings {
  // Resolve every entry before starting a worker, including its destructor.
  _Bindings(DynamicLibrary lib) {
    start = lib.lookupFunction<_Start, _Open>('lalia_sim_start');
    send = lib.lookupFunction<_Send, _Write>('lalia_sim_send');
    ack = lib.lookupFunction<Bool Function(_Handle), bool Function(_Handle)>(
      'lalia_sim_ack',
    );
    close = lib
        .lookupFunction<
          Bool Function(_Handle, Bool),
          bool Function(_Handle, bool)
        >('lalia_sim_close');
    final destructor = lib.lookup<NativeFunction<_Release>>(
      'lalia_sim_release',
    );
    release = destructor.asFunction<void Function(_Handle)>();
    finalizer = NativeFinalizer(destructor);
  }

  late final _Open start;
  late final _Write send;
  late final bool Function(_Handle) ack;
  late final bool Function(_Handle, bool) close;
  late final void Function(_Handle) release;
  late final NativeFinalizer finalizer;
}

T _copy<T>(Uint8List bytes, T Function(Pointer<Uint8>, int) call) {
  final data = malloc<Uint8>(bytes.length + 1);
  try {
    data.asTypedList(bytes.length).setAll(0, bytes);
    return call(data, bytes.length);
  } finally {
    malloc.free(data);
  }
}

/// The owning isolate receives integer input credits, copied LF-terminated
/// records and finally one boolean after the worker has been joined.
final class EmbeddedSession implements Finalizable {
  factory EmbeddedSession.open(
    String library, {
    String? stateFile,
    bool pairing = false,
    bool otherSimulator = false,
  }) {
    if (!Platform.isLinux ||
        sizeOf<IntPtr>() != 8 ||
        NativeApi.majorVersion != 2) {
      throw UnsupportedError(
        'Embedded simulation requires 64-bit Linux and Dart API DL 2.',
      );
    }
    if ((pairing && stateFile != null) || (otherSimulator && !pairing)) {
      throw ArgumentError('Simulated setup is ephemeral.');
    }
    final api = _libraries.putIfAbsent(
      library,
      () => _Bindings(DynamicLibrary.open(library)),
    );
    final mode = stateFile != null
        ? 3
        : otherSimulator
        ? 2
        : pairing
        ? 1
        : 0;
    return EmbeddedSession._(api, mode, stateFile ?? '');
  }

  EmbeddedSession._(this._api, int mode, String path) {
    final port = ReceivePort();
    try {
      _handle = _copy(
        utf8.encode(path),
        (data, length) => _api.start(
          NativeApi.postCObject,
          port.sendPort.nativePort,
          mode,
          data,
          length,
        ),
      );
      if (_handle == nullptr) {
        throw const CoreFailure('Could not start the simulator.');
      }
      _api.finalizer.attach(this, _handle, detach: this);
    } catch (_) {
      port.close();
      rethrow;
    }
    // Keep the port running even when the snapshot reader pauses. Input
    // credits and the worker's terminal status are not snapshot data.
    // Withhold output acknowledgements instead: at most four records can
    // be waiting in the controller while that reader is paused.
    _records = StreamController<Uint8List>(
      sync: true,
      onListen: _resume,
      onPause: () => _paused = true,
      onResume: _resume,
      onCancel: () {
        if (!_done.isCompleted) unawaited(stop());
      },
    );
    port.listen((Object? event) {
      if (event is int) {
        _credits += event;
        _flush();
        return;
      }
      if (event is Uint8List) {
        if (_discard) return;
        _unacknowledged++;
        _records.add(event);
        if (!_paused) _acknowledge();
        return;
      }
      port.close();
      _closing = true;
      _pending.clear();
      _api.finalizer.detach(this);
      _api.release(_handle);
      _done.complete();
      if (!_discard && event != true) {
        _failure = const CoreFailure('The embedded simulator stopped.');
      }
      if (_failure case final error?) _records.addError(error);
      unawaited(_records.close());
    });
  }

  final _Bindings _api;
  late final _Handle _handle;
  late final StreamController<Uint8List> _records;
  final _done = Completer<void>();
  final _pending = Queue<Uint8List>();
  int _credits = 0, _queued = 0;
  int _unacknowledged = 0;
  bool _paused = true;
  bool _inputClosed = false;
  bool _closing = false, _discard = false;
  CoreFailure? _failure;

  Stream<Uint8List> get records => _records.stream;

  void _resume() {
    _paused = false;
    _acknowledge();
  }

  void _acknowledge() {
    // The worker may already have joined while its final records waited.
    if (_discard || _done.isCompleted) return;
    while (_unacknowledged > 0) {
      if (!_api.ack(_handle)) {
        fail('Could not acknowledge a simulator record.');
        return;
      }
      _unacknowledged--;
    }
  }

  bool send(String line) => _enqueue(utf8.encode(line));

  /// Capture arbitrary bytes now, even if native input is backpressured.
  bool sendBytes(Uint8List bytes) => _enqueue(Uint8List.fromList(bytes));

  // Core.send is synchronous. Bound its burst buffer by actual bytes
  // including a charge for empty records. One record always fits on its
  // own, so neither command nor snapshot size depends on the transport.
  static const _budget = 8 * 1024 * 1024, _overhead = 64;

  bool _enqueue(Uint8List bytes) {
    if (_closing) return false;
    final cost = bytes.length + _overhead;
    if (bytes.contains(10) ||
        (_pending.isNotEmpty && _queued + cost > _budget)) {
      fail('The embedded simulator could not queue a command.');
      return false;
    }
    _pending.add(bytes);
    _queued += cost;
    _flush();
    return !_discard;
  }

  void _flush() {
    if (_discard || _inputClosed) return;
    while (_credits > 0 && _pending.isNotEmpty) {
      final bytes = _pending.removeFirst();
      _queued -= bytes.length + _overhead;
      _credits--;
      if (!_copy(bytes, (data, length) => _api.send(_handle, data, length))) {
        fail('The embedded simulator stopped accepting commands.');
        return;
      }
    }
    if (_closing && _pending.isEmpty) {
      _inputClosed = true;
      if (!_api.close(_handle, false)) fail('Could not close the simulator.');
    }
  }

  void fail(String reason) {
    if (_discard || _done.isCompleted) return;
    _failure = CoreFailure(reason);
    unawaited(stop());
  }

  /// Close only the input. Keep taking records until the worker exits.
  Future<void> close() {
    if (!_closing) {
      _closing = true;
      if (!_records.hasListener) _resume();
      _flush();
    }
    return _done.future;
  }

  /// Cancellation also releases a producer waiting for a paused reader.
  Future<void> stop() {
    if (!_discard && !_done.isCompleted) {
      _closing = _discard = true;
      _pending.clear();
      if (!_api.close(_handle, true)) {
        _failure ??= const CoreFailure('Could not cancel the simulator.');
      }
    }
    return _done.future;
  }
}
