import 'dart:async';

import 'package:flutter/foundation.dart' show debugPrint;
import 'package:flutter/services.dart';

import 'frb/api/voice.dart' show MySoundDto, SoundAppDto;
import 'voice.dart' show ListedApp;

/// The part of the runner that records an app of this computer.
class AppSound {
  static const _channel = MethodChannel('lalia/app_sound');

  BigInt? _number;

  /// Those that have a stream now, never this one, and first those that play.
  /// Null: this version of the
  /// app cannot record them.
  static Future<List<ListedApp>?> apps({int? window}) async {
    try {
      final rows = await _channel.invokeListMethod<Object?>('apps', window);
      return [
        for (final row in rows ?? const <Object?>[])
          if (row case [String name, String program, bool plays, bool of])
            (
              app: SoundAppDto(name: name, program: program),
              plays: plays,
              window: of,
            ),
      ];
    } on MissingPluginException {
      return null;
    }
  }

  /// [sound] goes with my screen now, null for none. The runner records it
  /// until the core closes the other end of [take]. If it cannot, [close]
  /// tells the core.
  void follow(
    MySoundDto? sound, {
    required int? Function(BigInt number) take,
    required void Function(int socket) close,
  }) {
    if (sound?.number == _number) return;
    _number = sound?.number;
    if (sound == null) return;
    if (take(sound.number) case final socket?) {
      unawaited(_record(sound, socket, close));
    }
  }

  Future<void> _record(
    MySoundDto sound,
    int socket,
    void Function(int socket) close,
  ) async {
    try {
      await _channel.invokeMethod<void>('record', [
        socket,
        sound.number.toInt(),
        sound.app.name,
        sound.app.program,
      ]);
    } on MissingPluginException {
      close(socket);
    } on PlatformException catch (e) {
      debugPrint('sound of an app: $e');
      close(socket);
    }
  }
}
