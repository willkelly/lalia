import 'package:flutter/material.dart';

import 'theme.dart';
import 'voice_channel.dart';

/// Mounted for one call, including its final audio error. The channel carries local
/// route intent; only peer snapshots may describe the mic as muted.
class VoiceAudio extends StatefulWidget {
  const VoiceAudio({
    super.key,
    required this.generation,
    required this.selectable,
    required this.controls,
  });
  final int generation;
  final bool selectable;
  final Widget Function(Widget? audio, String? notice) controls;

  @override
  State<VoiceAudio> createState() => _VoiceAudioState();
}

class _VoiceAudioState extends State<VoiceAudio> {
  static const runner = ChannelVoiceRunner();
  AudioDevices? _devices;
  AudioChoice? _choice;
  String? _notice;
  late VoidCallback _unsubscribe;
  int _revision = -1;
  bool _open = false, _applying = false;

  @override
  void initState() {
    super.initState();
    _subscribe();
  }

  void _subscribe() {
    _unsubscribe = runner.listen(_update);
    runner.devices().then(_update);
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

  void _update(Object? value) {
    if (!mounted || value is! List<Object?> || value.isEmpty) return;
    final revision = value.first;
    if (revision is! int || revision <= _revision) return;
    final devices = widget.selectable ? AudioDevices.read(value) : null;
    setState(() {
      _revision = revision;
      _notice = AudioDevices.notice(
        value,
        widget.generation,
        live: widget.selectable,
      );
      _devices = devices?.generation == widget.generation ? devices : null;
      _choice = _devices?.current;
      _applying = false;
      if (_devices == null) _open = false;
    });
  }

  Future<void> _apply(AudioDevices devices, AudioChoice choice) async {
    if (!mounted ||
        !_open ||
        _applying ||
        devices != _devices ||
        choice != _choice) {
      return;
    }
    setState(() => _applying = true);
    final accepted = await runner.apply(devices, choice);
    if (!mounted || devices != _devices) return;
    setState(() {
      _applying = false;
      _open = !accepted;
      _choice = devices.current;
    });
    if (!accepted) _update(await runner.devices());
  }

  @override
  Widget build(BuildContext context) {
    final devices = _devices;
    final choice = _choice;
    if (devices == null || choice == null) {
      return widget.controls(null, _notice);
    }
    final controls = widget.controls(
      TextButton(
        onPressed: _applying
            ? null
            : () => setState(() {
                _open = !_open;
                _choice = devices.current;
              }),
        child: Text(_open ? 'Cancel' : 'Audio'),
      ),
      _notice,
    );
    if (!_open) return controls;
    // Keep call safety controls reachable while scrolling a long list.
    return LayoutBuilder(
      builder: (context, box) => Column(
        mainAxisSize: MainAxisSize.min,
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          ConstrainedBox(
            constraints: BoxConstraints(maxHeight: box.maxHeight * .65),
            child: controls,
          ),
          Flexible(
            child: SingleChildScrollView(child: _options(devices, choice)),
          ),
        ],
      ),
    );
  }

  Widget _options(AudioDevices devices, AudioChoice choice) {
    final current = devices.current;
    final stereo = devices.outputs.any(
      (d) => d.index == choice.output && d.stereo,
    );
    Widget choices(String title, List<AudioDevice> items, bool output) => Wrap(
      spacing: Lalia.gap,
      crossAxisAlignment: WrapCrossAlignment.center,
      children: [
        Text(title, style: const TextStyle(color: Lalia.textDim)),
        for (final device in items)
          ChoiceChip(
            label: Text(device.name, overflow: TextOverflow.ellipsis),
            selected: device.index == (output ? choice.output : choice.input),
            onSelected: _applying
                ? null
                : (_) {
                    if (devices != _devices) return;
                    setState(
                      () => _choice = (
                        output: output ? device.index : choice.output,
                        input: output ? choice.input : device.index,
                        headphones:
                            choice.headphones &&
                            (!output || choice.output == device.index),
                      ),
                    );
                  },
          ),
      ],
    );
    return Column(
      // A pointer down on one device must never select its replacement.
      key: ValueKey(devices.revision),
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        choices('Output', devices.outputs, true),
        choices('Microphone', devices.inputs, false),
        if (stereo)
          ChoiceChip(
            label: const Text('Use headphones for spatial audio'),
            selected: choice.headphones,
            onSelected: _applying
                ? null
                : (on) {
                    if (devices != _devices) return;
                    setState(
                      () => _choice = (
                        output: choice.output,
                        input: choice.input,
                        headphones: on,
                      ),
                    );
                  },
          ),
        if (current.headphones &&
            (choice.output != current.output || !choice.headphones))
          const Text('Leaving headphones may play this call through speakers.'),
        TextButton(
          key: ValueKey(choice),
          onPressed: choice == current || _applying
              ? null
              : () => _apply(devices, choice),
          child: const Text('Apply and mute'),
        ),
      ],
    );
  }
}
