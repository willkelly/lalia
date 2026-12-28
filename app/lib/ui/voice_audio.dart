import 'dart:async';

import 'package:flutter/foundation.dart' show ValueListenable, setEquals;
import 'package:flutter/material.dart';

import '../core/voice.dart' show VoiceEffect;
import '../core/voice_runner.dart';
import 'model.dart';
import 'pane.dart' show Glyph;
import 'theme.dart';
import 'voice_level.dart' show SpeechLevel;
import 'voice_menu.dart';

/// Mounted for one join. The runner's list says which devices there are; only
/// the core says what the microphone does.
class VoiceAudio extends StatefulWidget {
  const VoiceAudio({
    super.key,
    required this.join,
    required this.effectsOff,
    required this.mark,
    required this.applyMutes,
    required this.onEvent,
    required this.settings,
    required this.controls,
  });
  final BigInt join;
  final Set<VoiceEffect> effectsOff;

  /// How sure it must be that I speak. Null: automatic.
  final int? mark;

  /// Whether the microphone stays closed after a change of device.
  final bool applyMutes;
  final void Function(UiEvent event) onEvent;

  /// The devices and the level are null before the worker has said anything.
  final Widget Function(
    AudioDevices? devices,
    VoiceRunner runner,
    ValueListenable<SpeechLevel?> level,
  )
  settings;
  final Widget Function(List<Widget> audio, String? notice) controls;

  @override
  State<VoiceAudio> createState() => _VoiceAudioState();
}

class _VoiceAudioState extends State<VoiceAudio> {
  final runner = VoiceRunner();
  final _level = ValueNotifier<SpeechLevel?>(null);
  AudioDevices? _devices;
  AudioChoice? _choice;
  String? _notice;
  late VoidCallback _unsubscribe;
  int _revision = -1, _generation = -1, _told = 0;
  final _menu = MenuController();
  bool _applying = false;

  /// The microphone that I know of: the last one in use, or the one I chose.
  /// Null when the next one is no surprise.
  String? _microphone;

  @override
  void initState() {
    super.initState();
    _subscribe();
  }

  void _subscribe() {
    _unsubscribe = runner.listen((call) {
      switch ((call.method, call.arguments)) {
        case ('devices', final value):
          _told++;
          _update(value);
        case ('sending', [final int opening, bool()]):
          // An active request means capture. Encoding alone says nothing
          // about whether the transport accepted a packet.
          widget.onEvent(VoiceCapture(opening));
        case ('speaking', [final int generation, final List<Object?> ids])
            when generation >= _generation:
          _generation = generation;
          widget.onEvent(VoiceHears({...ids.whereType<String>()}));
        case ('microphone', [final String name]):
          if (_microphone != null && _microphone != name) {
            widget.onEvent(MicrophoneMoved(name));
          }
          _microphone = name;
        case ('noise', [final int state]):
          widget.onEvent(
            NoiseTold(switch (state) {
              2 => NoiseGaveUp.tooSlow,
              3 => NoiseGaveUp.broken,
              _ => null,
            }),
          );
        case ('level', [_, final int heard, final int mark]):
          _level.value = (heard: heard, mark: mark);
      }
    });
    final told = _told;
    // An answer from before it says less than what came by itself.
    runner.devices().then((value) {
      if (_told == told) _update(value);
    });
    unawaited(runner.signs());
    unawaited(runner.effects(off: widget.effectsOff));
    unawaited(runner.mark(widget.mark));
  }

  @override
  void didUpdateWidget(VoiceAudio old) {
    super.didUpdateWidget(old);
    if (!setEquals(old.effectsOff, widget.effectsOff)) {
      unawaited(runner.effects(off: widget.effectsOff));
    }
    if (old.mark != widget.mark) unawaited(runner.mark(widget.mark));
  }

  @override
  void deactivate() {
    _unsubscribe();
    super.deactivate();
  }

  @override
  void activate() {
    super.activate();
    _subscribe();
  }

  @override
  void dispose() {
    _level.dispose();
    super.dispose();
  }

  void _update(Object? value) {
    if (!mounted || value is! List<Object?> || value.isEmpty) return;
    final revision = value.first;
    if (revision is! int || revision < _revision) return;
    final same = revision == _revision;
    final devices = AudioDevices.read(value);
    setState(() {
      _revision = revision;
      _notice = AudioDevices.notice(value);
      _devices = devices;
      if (!same || _choice == null) _choice = _devices?.current;
    });
    widget.onEvent(
      DevicesListed(
        join: widget.join,
        microphones: devices?.hasMicrophone,
        missing: devices?.missing,
        speaker: devices?.channels != 0,
      ),
    );
  }

  Future<void> _apply(AudioDevices devices, AudioChoice choice) async {
    if (!mounted ||
        !_menu.isOpen ||
        _applying ||
        devices.revision != _devices?.revision ||
        choice != _choice) {
      return;
    }
    setState(() => _applying = true);
    final before = _microphone;
    if (choice.input != devices.current.input) {
      _microphone = devices.microphoneOf(choice);
    }
    final accepted = await runner.apply(devices, choice);
    if (!mounted) return;
    // A newer list may have come before this answer.
    setState(() {
      _applying = false;
      _choice = _devices?.current;
    });
    if (accepted) {
      if (_menu.isOpen) _menu.close();
    } else {
      _microphone = before;
      _update(await runner.devices());
    }
  }

  @override
  Widget build(BuildContext context) {
    final devices = _devices;
    final choice = _choice;
    if (devices == null || choice == null) {
      return widget.controls([
        widget.settings(devices, runner, _level),
      ], _notice);
    }
    return widget.controls([
      widget.settings(devices, runner, _level),
      VoiceMenu(
        controller: _menu,
        onClose: () {
          if (mounted) setState(() => _choice = _devices?.current);
        },
        button: (toggle, _) => IconButton(
          tooltip: 'Audio',
          onPressed: _applying ? null : toggle,
          icon: const Glyph(Icons.speaker_outlined, size: 20),
        ),
        children: [_options(devices, choice)],
      ),
    ], _notice);
  }

  Widget _options(AudioDevices devices, AudioChoice choice) {
    final current = devices.current;
    Widget choices(String title, List<AudioDevice> items, bool output) =>
        Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Text(title, style: const TextStyle(color: Lalia.textDim)),
            Wrap(
              spacing: Lalia.gap,
              children: [
                for (final device in items)
                  ChoiceChip(
                    label: Text(device.name, overflow: TextOverflow.ellipsis),
                    selected:
                        device.index == (output ? choice.output : choice.input),
                    onSelected: _applying
                        ? null
                        : (_) {
                            if (devices.revision != _devices?.revision) {
                              return;
                            }
                            setState(
                              () => _choice = (
                                output: output ? device.index : choice.output,
                                input: output ? choice.input : device.index,
                              ),
                            );
                          },
                  ),
              ],
            ),
            const SizedBox(height: 8),
          ],
        );
    return Column(
      // A pointer down on one device must never select its replacement.
      key: ValueKey(devices.revision),
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        choices('Output', devices.outputs, true),
        choices('Microphone', devices.inputs, false),
        Wrap(
          children: [
            TextButton(onPressed: _menu.close, child: const Text('Cancel')),
            FilledButton(
              key: ValueKey(choice),
              onPressed: choice == current || _applying
                  ? null
                  : () => _apply(devices, choice),
              child: Text(widget.applyMutes ? 'Apply and mute' : 'Apply'),
            ),
          ],
        ),
      ],
    );
  }
}
