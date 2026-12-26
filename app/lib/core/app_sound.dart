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
  /// until the core of this [session] ends the line that it takes there. If it
  /// cannot, [refuse] tells the core.
  void follow(
    MySoundDto? sound, {
    required BigInt session,
    required void Function(BigInt number) refuse,
  }) {
    if (sound == null || sound.number == _number) return;
    _number = sound.number;
    unawaited(_record(session, sound, refuse));
  }

  Future<void> _record(
    BigInt session,
    MySoundDto sound,
    void Function(BigInt number) refuse,
  ) async {
    try {
      await _channel.invokeMethod<void>('record', [
        session.toInt(),
        sound.number.toInt(),
        sound.app.name,
        sound.app.program,
      ]);
    } on MissingPluginException {
      refuse(sound.number);
    } on PlatformException catch (e) {
      debugPrint('sound of an app: $e');
      refuse(sound.number);
    }
  }
}
