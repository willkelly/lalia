import 'dart:async';

import 'package:flutter/services.dart';

enum TalkPortalKind { choosing, down, up, lost }

class TalkPortalEvent {
  const TalkPortalEvent({
    required this.generation,
    required this.kind,
    required this.monotonicMicros,
    this.reason,
    this.changedKey,
  });

  final int generation;
  final TalkPortalKind kind;

  /// CLOCK_MONOTONIC at the runner, before dispatch to Dart.
  final int monotonicMicros;

  /// On loss, end any press and retire this generation immediately.
  final String? reason;
  final int? changedKey;
}

class TalkPortalException implements Exception {
  const TalkPortalException(this.code, [this.changedKey]);

  /// `register` means the desktop could not identify Lalia. `changed`
  /// carries the desktop's assignment, if available. Stay local on any error.
  final String code;
  final int? changedKey;
}

typedef TalkAssignment = ({int key, String trigger});

abstract interface class TalkPortal {
  /// Subscribe before binding. Each attempt needs a new, increasing positive
  /// generation, even when restoring the same physical key (F2 through F24).
  Stream<TalkPortalEvent> get events;

  /// Returns the granted key and description. Omit [restoreTrigger] only
  /// during explicit setup. With [configure], the remembered assignment is
  /// reported by [TalkPortalKind.choosing]. Only a new choice completes the
  /// future. Test the pair of edges before saving the result.
  Future<TalkAssignment> bind({
    required int generation,
    required int functionKey,
    String? restoreTrigger,
    bool configure = false,
  });

  /// Also cancels an unanswered request. Cannot cancel a newer binding.
  Future<void> unbind(int generation);
}

class LinuxTalkPortal implements TalkPortal {
  LinuxTalkPortal._() {
    _channel.setMethodCallHandler(_receive);
  }

  static final instance = LinuxTalkPortal._();
  static const _channel = MethodChannel('org.lalia.lalia/talk_portal');
  final _events = StreamController<TalkPortalEvent>.broadcast(sync: true);
  int _last = 0;
  int? _current;

  @override
  Stream<TalkPortalEvent> get events => _events.stream;

  Future<void> _receive(MethodCall call) async {
    if (call.arguments case [
      int generation,
      int micros,
      String? reason,
      int? key,
    ]) {
      if (generation != _current) return;
      final kind = switch (call.method) {
        'choosing' => TalkPortalKind.choosing,
        'down' => TalkPortalKind.down,
        'up' => TalkPortalKind.up,
        _ => TalkPortalKind.lost,
      };
      if (kind == TalkPortalKind.lost) _current = null;
      _events.add(
        TalkPortalEvent(
          generation: generation,
          kind: kind,
          monotonicMicros: micros,
          reason: reason,
          changedKey: key,
        ),
      );
    }
  }

  @override
  Future<TalkAssignment> bind({
    required int generation,
    required int functionKey,
    String? restoreTrigger,
    bool configure = false,
  }) async {
    if (configure && restoreTrigger != null) {
      throw const TalkPortalException('invalid');
    }
    if (generation <= _last) throw const TalkPortalException('stale');
    _current = _last = generation;
    try {
      final method = configure ? 'configure' : 'bind';
      final reply = await _channel.invokeMethod<Object?>(method, [
        generation,
        functionKey,
        restoreTrigger,
      ]);
      if (_current != generation) throw const TalkPortalException('stale');
      if (reply case [int key, String trigger]) {
        if (trigger.isNotEmpty &&
            (restoreTrigger == null ||
                key == functionKey && trigger == restoreTrigger)) {
          return (key: key, trigger: trigger);
        }
      }
      await unbind(generation);
      throw const TalkPortalException('changed');
    } on MissingPluginException {
      if (_current == generation) _current = null;
      throw const TalkPortalException('unavailable');
    } on PlatformException catch (error) {
      if (_current == generation) _current = null;
      final actual = error.details;
      throw TalkPortalException(error.code, actual is int ? actual : null);
    }
  }

  @override
  Future<void> unbind(int generation) async {
    if (_current != generation) return;
    _current = null;
    try {
      await _channel.invokeMethod<void>('unbind', generation);
    } on MissingPluginException {
      // No native registration on this platform.
    } on PlatformException catch (error) {
      throw TalkPortalException(error.code);
    }
  }
}
