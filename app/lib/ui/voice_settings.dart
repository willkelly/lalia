import 'package:flutter/foundation.dart' show ValueListenable;
import 'package:flutter/material.dart';

import '../core/voice.dart';
import '../core/voice_runner.dart' show AudioDevices, VoiceRunner;
import 'ident.dart';
import 'model.dart';
import 'pane.dart' show Glyph;
import 'store.dart';
import 'talk_status.dart';
import 'theme.dart';
import 'voice_level.dart';
import 'voice_menu.dart';
import 'voice_places.dart';

/// The switches of the sound and, one button further, the places. Nothing in
/// here touches the microphone.
class VoiceSettings extends StatefulWidget {
  const VoiceSettings(
    this.store,
    this.devices,
    this.runner,
    this.level, {
    super.key,
  });
  final Store store;
  final AudioDevices? devices;
  final VoiceRunner runner;
  final ValueListenable<SpeechLevel?> level;

  @override
  State<VoiceSettings> createState() => _VoiceSettingsState();
}

class _VoiceSettingsState extends State<VoiceSettings> {
  bool _places = false;
  final _menu = MenuController();

  UiState get _s => widget.store.state;

  /// What the worker says is in force, and before that what is saved.
  bool _on(VoiceEffect effect) =>
      widget.devices?.effects.contains(effect) ??
      !_s.channelPrefs.effectsOff.contains(effect);

  @override
  Widget build(BuildContext context) {
    return VoiceMenu(
      controller: _menu,
      page: _places,
      onClose: () {
        if (mounted) setState(() => _places = false);
      },
      button: (toggle, isOpen) => Semantics(
        identifier: 'voice:settings',
        container: true,
        expanded: isOpen,
        child: IconButton(
          tooltip: 'Voice settings',
          onPressed: toggle,
          icon: const Glyph(Icons.tune, size: 20),
        ),
      ),
      children: [
        TalkStatus(widget.store, beforeChange: _menu.close),
        if (_places)
          ..._tuning(VoiceMenu.innerWidth(context))
        else
          ..._switches(),
      ],
    );
  }

  /// What opens the microphone, as the core says it.
  List<Widget> _ways() {
    final way = _s.voice?.way;
    return [
      const Text('Your microphone sends'),
      const SizedBox(height: Lalia.gap),
      Wrap(
        spacing: Lalia.gap,
        runSpacing: Lalia.gap,
        children: [
          for (final (it, words) in const [
            (VoiceWayDto.speak, 'When I speak'),
            (VoiceWayDto.hold, 'Push to talk'),
            (VoiceWayDto.always, 'Always on'),
          ])
            ChoiceChip(
              label: Text(words),
              selected: way == it,
              onSelected: (_) => widget.store.dispatch(DoVoice(ChooseWay(it))),
            ),
        ],
      ),
      const SizedBox(height: 2 * Lalia.gap),
      if (way == VoiceWayDto.hold) ...[
        Align(
          alignment: Alignment.centerLeft,
          child: TextButton(
            onPressed: () {
              _menu.close();
              widget.store.dispatch(const OpenSettings());
              widget.store.talk.choose();
            },
            child: const Text('Change talk key'),
          ),
        ),
      ],
      if (way == VoiceWayDto.speak)
        VoiceLevel(
          runner: widget.runner,
          level: widget.level,
          open: _s.micOpen,
          mark: _s.channelPrefs.speechMark,
          onMark: (mark) =>
              widget.store.dispatch(SetSpeechMark(_s.channelScope, mark)),
        ),
      const Divider(),
    ];
  }

  List<Widget> _noise() {
    final wished = _s.channelPrefs.noise;
    final failure = wished == NoiseChoice.strong ? _s.noiseGaveUp : null;
    return [
      const Text('Noise suppression'),
      const SizedBox(height: Lalia.gap),
      Wrap(
        spacing: Lalia.gap,
        runSpacing: Lalia.gap,
        children: [
          for (final (choice, label) in const [
            (NoiseChoice.none, 'None'),
            (NoiseChoice.simple, 'Simple'),
            (NoiseChoice.strong, 'Strong'),
          ])
            ChoiceChip(
              label: Text(label),
              selected: wished == choice,
              onSelected: choice == NoiseChoice.strong && failure != null
                  ? null
                  : (_) => widget.store.dispatch(
                      SetNoiseChoice(_s.channelScope, choice),
                    ),
            ),
        ],
      ),
      if (failure != null) ...[
        Text(switch (failure) {
          NoiseGaveUp.tooSlow =>
            'Using Simple. Your computer is too busy for Strong.',
          NoiseGaveUp.broken => 'Using Simple. Strong is not working.',
        }),
        Align(
          alignment: Alignment.centerLeft,
          child: TextButton(
            onPressed: widget.runner.tryStrong,
            child: const Text('Try again'),
          ),
        ),
      ],
    ];
  }

  Widget _switch(VoiceEffect effect, String title) => Semantics(
    identifier: ident('voice-effect', effect.name),
    container: true,
    child: SwitchListTile(
      contentPadding: EdgeInsets.zero,
      title: Text(title),
      subtitle: switch (effect) {
        VoiceEffect.echo => const Text(
          'Turn this on if others hear themselves. With headphones you '
          "don't need it. While it is on, others sound softer when you "
          'talk.',
        ),
        VoiceEffect.positional when widget.devices?.channels == 1 => const Text(
          'This output has one channel.',
        ),
        _ => null,
      },
      value: _on(effect),
      // The worker may not have done the last press yet. This turns what
      // was asked for then.
      onChanged: (_) => widget.store.dispatch(
        SetVoiceEffect(
          _s.channelScope,
          effect,
          _s.channelPrefs.effectsOff.contains(effect),
        ),
      ),
    ),
  );

  List<Widget> _switches() => [
    ..._ways(),
    _switch(VoiceEffect.echo, 'Echo removal (experimental)'),
    ..._noise(),
    _switch(VoiceEffect.level, 'Automatic volume'),
    _switch(VoiceEffect.positional, 'Positional audio'),
    if (_on(VoiceEffect.positional))
      Align(
        alignment: Alignment.centerRight,
        child: OutlinedButton.icon(
          onPressed: () => setState(() => _places = true),
          iconAlignment: IconAlignment.end,
          icon: const Glyph(Icons.chevron_right, size: 20),
          label: const Text('Places'),
        ),
      ),
  ];

  List<Widget> _tuning(double width) {
    final voice = _s.voice;
    final people = onePerPerson(voice?.together ?? const []);
    void ask(VoiceDeed deed) => widget.store.dispatch(DoVoice(deed));
    return [
      Row(
        children: [
          IconButton(
            tooltip: 'Back',
            onPressed: () => setState(() => _places = false),
            icon: const Glyph(Icons.arrow_back, size: 20),
          ),
          const Expanded(child: Text('Places')),
        ],
      ),
      if (!_on(VoiceEffect.positional)) const Text('Positional audio is off.'),
      if (people.isEmpty)
        const Text('Nobody else is here.')
      else
        VoicePlaces(
          width: width,
          people: people,
          heard: _on(VoiceEffect.positional),
          focused: _s.windowFocused,
          onPlace: (member, degrees) => ask(PlacePerson(member, degrees)),
        ),
      for (final person in people)
        Semantics(
          key: ValueKey(person.memberIdHex),
          identifier: ident('voice-place-of', person.memberIdHex),
          container: true,
          explicitChildNodes: true,
          child: Wrap(
            alignment: WrapAlignment.spaceBetween,
            crossAxisAlignment: WrapCrossAlignment.center,
            children: [
              Text(
                [
                  person.name,
                  placeWords(person.place),
                  if (person.ownPlace) 'Own place',
                ].join(' · '),
                style: const TextStyle(fontSize: 14, color: Lalia.textDim),
              ),
              if (person.ownPlace)
                OutlinedButton(
                  onPressed: () => ask(PlacePerson(person.memberIdHex, null)),
                  child: const Text('Reset to automatic'),
                ),
            ],
          ),
        ),
      if (people.any((p) => p.ownPlace))
        Align(
          alignment: Alignment.centerRight,
          child: OutlinedButton(
            onPressed: () => ask(const ResetPlaces()),
            child: const Text('Reset all to automatic'),
          ),
        ),
    ];
  }
}
