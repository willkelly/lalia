import 'dart:async';

import 'package:flutter/foundation.dart' show debugPrint;
import 'package:flutter/services.dart';

import 'frb/api/voice.dart' show VoiceSocketsDto;
import 'voice.dart' show VoiceEffect;

typedef AudioDevice = ({int index, String name});
typedef AudioChoice = ({int output, int input});

/// A local Pulse list. Indices only have meaning in this exact revision. A
/// switched effect gives a new one with the old revision.
class AudioDevices {
  const AudioDevices(
    this.revision,
    this.generation,
    this.current,
    this.outputs,
    this.inputs,
    this.effects,
    this.channels, {
    required this.complete,
    required this.missing,
  });
  final int revision, generation;
  final AudioChoice current;
  final List<AudioDevice> outputs, inputs;

  /// Null while there is none but the system's.
  String? microphoneOf(AudioChoice choice) => choice.input == 0xffffffff
      ? null
      : inputs.firstWhere((d) => d.index == choice.input).name;

  /// Whether the last look at the devices worked.
  final bool complete;

  /// The chosen microphone, if it is not connected and none is in its place.
  final String? missing;

  /// Null: nobody can tell.
  bool? get hasMicrophone => complete ? inputs.any(_connected) : null;
  static bool _connected(AudioDevice input) => input.index < _notConnected;
  static const _notConnected = 0xfffffffe;

  /// Those in force.
  final Set<VoiceEffect> effects;

  /// Of the output in use. 0: the call waits for one.
  final int channels;

  static List<AudioDevice> _devices(List<Object?> rows) => [
    for (final row in rows)
      if (row case [int index, String label, String port])
        (index: index, name: port.isEmpty ? label : '$label · $port'),
  ];

  static AudioDevices? read(Object? value) {
    if (value case [
      int revision,
      int generation,
      int output,
      int input,
      List<Object?> effects,
      int channels,
      List<Object?> sinks,
      List<Object?> sources,
      String goneOutput,
      String goneInput,
      bool missing,
      bool failed,
      bool _,
    ]) {
      List<AudioDevice> all(List<Object?> rows, String gone) => [
        (index: 0xffffffff, name: 'System default'),
        ..._devices(rows),
        if (gone.isNotEmpty)
          (index: _notConnected, name: '$gone · Not connected'),
      ];
      final outputs = all(sinks, goneOutput);
      final inputs = all(sources, goneInput);
      if (effects.length == VoiceEffect.values.length &&
          outputs.where((d) => d.index == output).length == 1 &&
          inputs.where((d) => d.index == input).length == 1) {
        return AudioDevices(
          revision,
          generation,
          (output: output, input: input),
          outputs,
          inputs,
          {
            for (final effect in VoiceEffect.values)
              if (effects[effect.index] == true) effect,
          },
          channels,
          complete: !failed,
          missing: missing ? goneInput : null,
        );
      }
    }
    return null;
  }

  static String? notice(Object? value) {
    if (value case [_, _, _, ..., bool failed, bool fallback]) {
      final messages = [
        if (failed) "Can't read audio devices",
        if (fallback) 'Selected device unavailable, using system default',
      ];
      if (messages.isNotEmpty) return messages.join(' · ');
    }
    return null;
  }
}

/// The sound worker in the runner of the app.
class VoiceRunner {
  static const _channel = MethodChannel('lalia/voice');

  static Object? _listener;
  BigInt? _join;

  /// [join] is mine now, null for none. Gives the sockets of each join to
  /// the worker once. It ends with them.
  void follow(
    BigInt? join, {
    required VoiceSocketsDto? Function(BigInt join) take,
    required void Function(VoiceSocketsDto sockets) close,
    required void Function({required bool hasWorker}) found,
  }) {
    if (join == _join) return;
    _join = join;
    if (join == null) return;
    if (take(join) case final sockets?) {
      unawaited(_give(sockets, close, found));
    }
  }

  Future<void> _give(
    VoiceSocketsDto sockets,
    void Function(VoiceSocketsDto sockets) close,
    void Function({required bool hasWorker}) found,
  ) async {
    final both = [sockets.control, sockets.packets];
    var given = false;
    try {
      given = await _channel.invokeMethod<bool>('joined', both) ?? false;
      found(hasWorker: true);
    } on MissingPluginException {
      found(hasWorker: false);
    } on PlatformException catch (e) {
      debugPrint('voice: $e');
    }
    if (!given) close(sockets);
  }

  void Function() listen(void Function(MethodCall call) receive) {
    final owner = _listener = Object();
    _channel.setMethodCallHandler((call) async {
      if (_listener == owner) receive(call);
    });
    return () {
      if (_listener != owner) return;
      _listener = null;
      _channel.setMethodCallHandler(null);
    };
  }

  Future<Object?> devices() => _call<Object>('devices');

  /// Asks it to say again what holds now: it tells only what changes.
  Future<void> signs() => _call<void>('signs');

  Future<bool> apply(AudioDevices devices, AudioChoice choice) async =>
      await _call<bool>('applyAudio', [
        devices.generation,
        devices.revision,
        choice.output,
        choice.input,
      ]) ==
      true;

  /// Takes effect at once, also while the microphone is open.
  Future<void> effects({required Set<VoiceEffect> off}) => _call<void>(
    'effects',
    [for (final effect in VoiceEffect.values) !off.contains(effect)],
  );

  /// How sure the detector must be that I speak, 0 to 100. Null: as it thinks
  /// best.
  Future<void> mark(int? mark) => _call<void>('threshold', mark);

  /// Whether it tells how sure it is. It never opens a microphone for that.
  Future<void> levels({required bool on}) => _call<void>('levels', on);

  Future<T?> _call<T>(String method, [Object? arguments]) async {
    try {
      return await _channel.invokeMethod<T>(method, arguments);
    } on PlatformException {
      return null;
    } on MissingPluginException {
      return null;
    }
  }
}
