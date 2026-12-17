import 'package:flutter/services.dart';

import '../core/core.dart';

typedef AudioDevice = ({int index, String name, bool stereo});
typedef AudioChoice = ({int output, int input, bool headphones});

/// A local Pulse list. Indices only have meaning in this exact revision.
class AudioDevices {
  const AudioDevices(
    this.revision,
    this.generation,
    this.current,
    this.outputs,
    this.inputs,
  );
  final int revision, generation;
  final AudioChoice current;
  final List<AudioDevice> outputs, inputs;

  static List<AudioDevice> _devices(List<Object?> rows) => [
    for (final row in rows)
      if (row case [int index, String label, String port, bool stereo])
        (
          index: index,
          name: port.isEmpty ? label : '$label · $port',
          stereo: stereo,
        ),
  ];

  static AudioDevices? read(Object? value) {
    if (value case [
      int revision,
      int generation,
      int output,
      int input,
      bool headphones,
      List<Object?> sinks,
      List<Object?> sources,
      bool _,
      bool _,
    ]) {
      final outputs = _devices(sinks);
      final inputs = [
        (index: 0xffffffff, name: 'System default', stereo: false),
        ..._devices(sources),
      ];
      if (outputs.where((d) => d.index == output).length == 1 &&
          inputs.where((d) => d.index == input).length == 1) {
        return AudioDevices(
          revision,
          generation,
          (output: output, input: input, headphones: headphones),
          outputs,
          inputs,
        );
      }
    }
    return null;
  }

  static String? notice(Object? value, int generation, {required bool live}) {
    if (value case [
      _,
      final call,
      ...,
      bool failed,
      bool fallback,
    ] when call == generation) {
      final messages = [
        if (failed) "Can't read audio devices",
        if (live && fallback)
          'Selected device unavailable, using system default',
      ];
      if (messages.isNotEmpty) return messages.join(' · ');
    }
    return null;
  }
}

class ChannelVoiceRunner implements VoiceRunner {
  const ChannelVoiceRunner();

  static const _channel = OptionalMethodChannel('lalia/voice');

  static Object? _listener;

  void Function() listen(void Function(Object?) receive) {
    final owner = _listener = Object();
    _channel.setMethodCallHandler((call) async {
      if (call.method == 'devices' && _listener == owner) {
        receive(call.arguments);
      }
    });
    return () {
      if (_listener != owner) return;
      _listener = null;
      _channel.setMethodCallHandler(null);
    };
  }

  Future<Object?> devices() => _call<Object>('devices');

  Future<bool> apply(AudioDevices devices, AudioChoice choice) async =>
      await _call<bool>('applyAudio', [
        devices.generation,
        devices.revision,
        choice.output,
        choice.input,
        choice.headphones,
      ]) ==
      true;

  Future<T?> _call<T>(String method, [Object? arguments]) async {
    try {
      return await _channel.invokeMethod<T>(method, arguments);
    } on PlatformException {
      // A failed voice launch must not prevent opening the chat.
      return null;
    }
  }

  @override
  Future<String?> prepare() => _call<String>('prepare');

  @override
  Future<bool> identify(String name, int pid) async =>
      await _call<bool>('identify', [name, pid]) == true;

  @override
  Future<void> cancel(String name) => _call<void>('cancel', name);
}
