import 'package:flutter/material.dart';

import '../core/voice.dart' show VoiceUnheardDto;
import 'model.dart';
import 'pane.dart' show Glyph;
import 'store.dart';
import 'theme.dart';

/// Only what the core and the sound worker say, even on a late release.
String micWords(UiState s) => switch (s.mic) {
  MicShown.off =>
    micProblem(s) ??
        switch (s.holdsToTalk) {
          false => 'You are muted',
          true when s.choosingTalk || s.globalTalk => 'Mic off',
          true => 'Hold ${s.talkLabel} to talk',
        },
  MicShown.starting => 'Mic starting, not sending',
  MicShown.listening => switch (s.outgoingProblem) {
    null => 'Listening, not sending',
    final reason => 'Mic open · ${reason.words}',
  },
  MicShown.sending => 'Sending',
};

Color micColor(UiState s, {bool onlyShortcut = false}) {
  if (s.mic == MicShown.sending) return Lalia.accent;
  if (!onlyShortcut && s.outgoingProblem?.warning == true) return Lalia.warning;
  return Lalia.text;
}

String? micProblem(UiState s) => switch (s.unheard) {
  VoiceUnheardDto.noMicrophone => 'No microphone',
  VoiceUnheardDto.refused => 'Microphone not allowed',
  VoiceUnheardDto.failed => 'Microphone not working',
  null => null,
};

IconData micSign(MicShown mic) => switch (mic) {
  MicShown.off => Icons.mic_off_outlined,
  MicShown.starting => Icons.pending_outlined,
  MicShown.listening => Icons.mic_none,
  MicShown.sending => Icons.mic,
};

String shortcutWords(UiState s) => '${s.talkLabel}, also in other apps';

Widget turnOffForCall(Store store) => TextButton(
  onPressed: store.talk.turnOffForCall,
  child: const Text('Turn off for this call'),
);

/// The call bar already shows the mic, active shortcut and its button.
class TalkStatus extends StatelessWidget {
  const TalkStatus(
    this.store, {
    this.onlyShortcut = false,
    this.pictureControls,
    this.beforeChange,
    this.inSettings = false,
    super.key,
  });
  final Store store;
  final bool onlyShortcut;

  /// Null away from the picture, false when its controls are hidden.
  final bool? pictureControls;
  final VoidCallback? beforeChange;
  final bool inSettings;

  /// These words cannot wait for the controls to come back.
  static bool urgent(Store store) {
    final s = store.state, talk = store.talk;
    return talk.releaseNeeded ||
        micProblem(s) != null ||
        s.outgoingProblem != null ||
        !talk.choosing && s.holdsToTalk && talk.problem != null;
  }

  @override
  Widget build(BuildContext context) => ListenableBuilder(
    listenable: Listenable.merge([store, store.talk]),
    builder: (context, _) {
      final s = store.state;
      if (s.voice?.mine == null) return const SizedBox.shrink();
      final talk = store.talk;
      final outside = s.globalTalk || talk.restoring;
      final warning = !talk.choosing && s.holdsToTalk ? talk.problem : null;
      final words = [
        if (!onlyShortcut) micWords(s),
        if (!onlyShortcut && s.globalTalk && !inSettings) shortcutWords(s),
        if (talk.restoring) 'Checking ${s.talkLabel} for other apps…',
        if (talk.releaseNeeded) 'Release and press again to talk.',
        ?warning,
      ].join(' · ');
      if (words.isEmpty) return const SizedBox.shrink();
      if (pictureControls == false && !urgent(store)) {
        if (s.mic == MicShown.off) return const SizedBox.shrink();
        return IgnorePointer(
          child: Semantics(
            liveRegion: true,
            label: words,
            child: ColoredBox(
              color: Lalia.panelRaised,
              child: Padding(
                padding: const EdgeInsets.all(6),
                child: Glyph(
                  micSign(s.mic),
                  size: 20,
                  color: s.mic == MicShown.sending ? Lalia.accent : Lalia.text,
                ),
              ),
            ),
          ),
        );
      }
      final row = Wrap(
        crossAxisAlignment: WrapCrossAlignment.center,
        children: [
          if (pictureControls == false && s.mic != MicShown.off)
            Glyph(micSign(s.mic), size: 20, color: Lalia.text),
          Semantics(
            liveRegion: true,
            identifier: 'voice:scope',
            child: Text(
              words,
              style: TextStyle(
                color: micColor(s, onlyShortcut: onlyShortcut),
                fontSize: 14,
              ),
            ),
          ),
          if (outside && !inSettings && (!onlyShortcut || talk.restoring))
            turnOffForCall(store),
          if (talk.changeAction case final action?
              when warning != null && !inSettings && s.coreStopped == null)
            TextButton(
              onPressed: () {
                beforeChange?.call();
                talk.changeKey();
              },
              child: Text(action),
            ),
        ],
      );
      if (pictureControls == null) return row;
      return ColoredBox(
        color: Lalia.panelRaised,
        child: SingleChildScrollView(
          primary: false,
          padding: const EdgeInsets.symmetric(horizontal: 8, vertical: 4),
          child: row,
        ),
      );
    },
  );
}
