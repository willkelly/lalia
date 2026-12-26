import 'package:flutter/gestures.dart'
    show EagerGestureRecognizer, kPrimaryButton;
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

import '../core/voice.dart';
import 'desktop_media.dart';
import 'film_view.dart';
import 'ident.dart';
import 'keys.dart' show talkKey;
import 'media_controls.dart' show Hint, SteadyText;
import 'model.dart';
import 'pane.dart' show Glyph, iconScale;
import 'share.dart' show VolumeSlider;
import 'store.dart';
import 'theme.dart';
import 'voice_audio.dart';
import 'voice_menu.dart';
import 'voice_settings.dart';

/// Somebody in voice. The icons stand in places of their own, so a name never
/// moves when one comes or goes.
class VoiceRow extends StatelessWidget {
  const VoiceRow(this.words, this.signs, {super.key});
  final String words;
  final Set<VoiceSign> signs;

  static IconData _icon(VoiceSign sign) => switch (sign) {
    VoiceSign.relayed => Icons.cell_tower,
    VoiceSign.talking => Icons.graphic_eq,
    VoiceSign.muted => Icons.mic_off_outlined,
    VoiceSign.streaming => Icons.screen_share_outlined,
  };

  @override
  Widget build(BuildContext context) {
    final talking = signs.contains(VoiceSign.talking);
    return Row(
      children: [
        Expanded(
          child: Text(
            words,
            style: TextStyle(
              fontSize: 14,
              color: talking ? Lalia.accent : Lalia.textDim,
            ),
          ),
        ),
        for (final sign in VoiceSign.values)
          SizedBox(
            width: 20 * iconScale(context),
            child: signs.contains(sign)
                ? Tooltip(
                    message: sign.words,
                    excludeFromSemantics: true,
                    child: Glyph(
                      _icon(sign),
                      size: 16,
                      color: sign == VoiceSign.talking
                          ? Lalia.accent
                          : Lalia.textDim,
                      semanticLabel: sign.words,
                    ),
                  )
                : null,
          ),
      ],
    );
  }
}

VoiceRow _others(UiState s, VoicePersonDto person) => VoiceRow(
  [person.name, ?filmSignWords(person)].join(' · '),
  s.signsOf(person),
);

/// Only what the core and the sound worker say: a button never says that it
/// worked.
String _mic(UiState s) => switch (s.mic) {
  MicShown.off =>
    _closed(s) ??
        (s.holdsToTalk ? 'Hold ${talkKey.keyLabel} to talk' : 'You are muted'),
  MicShown.starting => 'Mic starting, not sending',
  MicShown.listening => 'Listening, not sending',
  MicShown.sending => 'Sending',
};

IconData _micSign(MicShown mic) => switch (mic) {
  MicShown.off => Icons.mic_off_outlined,
  MicShown.starting => Icons.pending_outlined,
  MicShown.listening => Icons.hearing,
  MicShown.sending => Icons.mic,
};

/// Nobody muted this microphone, so "You are muted" would be wrong.
String? _closed(UiState s) => switch (s.unheard) {
  VoiceUnheardDto.noMicrophone => 'No microphone',
  VoiceUnheardDto.refused => 'Microphone not allowed',
  VoiceUnheardDto.failed => 'Microphone not working',
  null => null,
};

String _unheard(VoiceUnheardDto why, String? missing) => switch (why) {
  VoiceUnheardDto.noMicrophone when missing != null =>
    'The microphone $missing is not connected. You hear the others, but they '
        'cannot hear you. You can choose another one under Audio.',
  VoiceUnheardDto.noMicrophone =>
    'No microphone found. You hear the others, but they cannot hear you.',
  VoiceUnheardDto.refused =>
    'Your system does not let Lalia use the microphone. You hear the others, '
        'but they cannot hear you.',
  VoiceUnheardDto.failed =>
    'Your microphone does not work right now. You hear the others, but they '
        'cannot hear you.',
};

/// Who is in voice in [chat], or in the room of [film] in it.
class VoiceTile extends StatelessWidget {
  const VoiceTile(this.store, this.chat, {this.film, super.key});
  final Store store;
  final String chat;
  final PostedFilm? film;

  @override
  Widget build(BuildContext context) {
    final s = store.state;
    final voice = s.voice!, film = this.film;
    final here = film == null ? voice.place == chat : voice.film == film;
    final people = film == null ? voice.places[chat] : voice.films[film];
    return Semantics(
      identifier: film == null
          ? ident('voice-place', chat)
          : ident('film-place', chat, film.$2, '${film.$3}'),
      container: true,
      explicitChildNodes: true,
      child: Container(
        margin: const EdgeInsets.only(bottom: Lalia.gap),
        padding: const EdgeInsets.all(Lalia.gap),
        decoration: const BoxDecoration(
          color: Lalia.background,
          borderRadius: Lalia.tileCorners,
        ),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            Text(
              film == null ? s.labelName(chat) : s.filmName(film),
              style: const TextStyle(fontWeight: FontWeight.w600),
            ),
            if (voice.mine != null && here)
              VoiceRow(['You', ?_closed(s)].join(' · '), s.mySigns),
            for (final person in people ?? const <VoicePersonDto>[])
              _others(s, person),
            if (film != null) ...[
              if (store.canPlayFilms &&
                  s.canJoinFilm(film) &&
                  voice.filmNames.containsKey(film)) ...[
                TextButton(
                  onPressed: () => store.watchPosted(film),
                  child: const Text('Join'),
                ),
                Text(
                  s.joinFilmWords,
                  style: const TextStyle(fontSize: 13, color: Lalia.textDim),
                ),
              ],
            ] else if (s.canJoinVoice(chat))
              // The line above the list may be scrolled away or not there.
              Tooltip(
                message: joinWords(voice),
                child: TextButton(
                  onPressed: () => store.dispatch(DoVoice(JoinVoice(chat))),
                  child: const Text('Join'),
                ),
              ),
          ],
        ),
      ),
    );
  }
}

/// Holding this is like holding the talk key. A lost pointer or keyboard
/// focus lets go too.
class _PushToTalk extends StatelessWidget {
  static const _release = 'Release to mute';
  static final _hold = 'Hold to talk (${talkKey.keyLabel})';

  const _PushToTalk(this.store);
  final Store store;
  static const _space = LogicalKeyboardKey.space;

  @override
  Widget build(BuildContext context) {
    final s = store.state;
    // Still down after the microphone has failed is not talking.
    final talking = s.talking != null && s.voice?.mine?.mic != VoiceMicDto.off;
    void start(Object by) => store.dispatch(HoldTalk(by));
    void stop(Object by) => store.dispatch(LetGo(by));

    return Semantics(
      identifier: 'voice:ptt',
      container: true,
      button: true,
      toggled: talking,
      child: Focus(
        onFocusChange: (focused) {
          if (!focused) stop(_space);
        },
        onKeyEvent: (_, event) {
          if (event.logicalKey != _space) {
            return KeyEventResult.ignored;
          }
          if (event is KeyDownEvent && !event.synthesized) start(_space);
          if (event is KeyUpEvent) stop(_space);
          return KeyEventResult.handled;
        },
        child: Builder(
          builder: (context) {
            // Thicker too, not only another colour.
            final edge = Focus.of(context).hasFocus ? 3.0 : 1.0;
            return MouseRegion(
              cursor: SystemMouseCursors.click,
              child: Listener(
                behavior: HitTestBehavior.opaque,
                onPointerDown: (e) {
                  if (e.buttons == kPrimaryButton) start(e.pointer);
                },
                onPointerCancel: (e) => stop(e.pointer),
                onPointerUp: (e) => stop(e.pointer),
                // The press is ours alone. A bar that scrolls would take it for
                // a drag: it would move, and no other finger could press
                // Leave.
                child: RawGestureDetector(
                  gestures: {
                    EagerGestureRecognizer:
                        GestureRecognizerFactoryWithHandlers<
                          EagerGestureRecognizer
                        >(EagerGestureRecognizer.new, (_) {}),
                  },
                  child: Container(
                    padding: EdgeInsets.symmetric(
                      horizontal: 11 - edge,
                      vertical: 9 - edge,
                    ),
                    decoration: BoxDecoration(
                      borderRadius: BorderRadius.circular(Lalia.radius),
                      color: talking ? Lalia.accent : Lalia.panel,
                      border: Border.all(
                        width: edge,
                        color: edge > 1 ? Lalia.text : Lalia.line,
                      ),
                    ),
                    child: SteadyText(
                      talking ? _release : _hold,
                      all: [_release, _hold],
                      style: TextStyle(
                        color: talking ? Lalia.background : Lalia.text,
                        fontSize: 13,
                      ),
                    ),
                  ),
                ),
              ),
            );
          },
        ),
      ),
    );
  }
}

/// Opens and closes my microphone, and says whether sound leaves.
class MicButtons extends StatelessWidget {
  const MicButtons(this.store, {super.key});
  final Store store;

  @override
  Widget build(BuildContext context) {
    final s = store.state, mic = s.mic;
    final mine = s.voice?.mine;
    if (mine == null) return const SizedBox();
    final on = mic == MicShown.sending;
    // One below the other where large text leaves no room.
    return Wrap(
      crossAxisAlignment: WrapCrossAlignment.center,
      children: [
        // Only a sign and no button: nothing but holding may open the
        // microphone there, or it would stay open with nobody holding it.
        if (s.holdsToTalk) ...[
          ExcludeSemantics(
            key: const ValueKey('voice-sign'),
            child: Glyph(
              _micSign(mic),
              size: 20,
              color: on ? Lalia.accent : Lalia.textDim,
            ),
          ),
          const SizedBox(width: Lalia.gap),
          _PushToTalk(store),
        ] else if (mic == MicShown.off)
          _button(
            store,
            'Unmute',
            _micSign(mic),
            MuteMic(mine.join, on: false),
            hint: _closed(s),
          )
        else
          _button(
            store,
            'Mute',
            _micSign(mic),
            MuteMic(mine.join, on: true),
            color: on ? Lalia.accent : Lalia.text,
          ),
      ],
    );
  }
}

Widget _button(
  Store store,
  String label,
  IconData icon,
  VoiceDeed deed, {
  String? hint,
  Color color = Lalia.text,
}) => Semantics(
  identifier: 'voice:${label.toLowerCase()}',
  container: true,
  child: Hint(
    hint ?? label,
    child: IconButton(
      onPressed: () => store.dispatch(DoVoice(deed)),
      color: color,
      icon: Glyph(icon, size: 20),
    ),
  ),
);

class _Volume extends StatelessWidget {
  const _Volume(this.store, this.person);
  final Store store;
  final VoicePersonDto person;

  @override
  Widget build(BuildContext context) {
    return VolumeSlider(
      percent: person.volume,
      onChanged: (v) =>
          store.dispatch(DoVoice(SetVolume(person.memberIdHex, v))),
    );
  }
}

Widget _people(Store store, List<VoicePersonDto> people) {
  return VoiceMenu(
    button: (toggle, isOpen) => Semantics(
      identifier: 'voice:people',
      label: 'People in voice',
      container: true,
      expanded: isOpen,
      child: TextButton.icon(
        onPressed: toggle,
        icon: const Glyph(Icons.people_outline, size: 18),
        label: Text('${people.length + 1}'),
      ),
    ),
    children: [
      if (people.isEmpty) const Text('Nobody else is here.'),
      for (final person in people)
        Semantics(
          key: ValueKey(person.deviceHex),
          identifier: ident('voice-person', person.deviceHex),
          container: true,
          explicitChildNodes: true,
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              _others(store.state, person),
              // A volume is kept for a person, not for a device.
              if (person.memberIdHex.isNotEmpty) _Volume(store, person),
            ],
          ),
        ),
    ],
  );
}

/// My own voice, in every chat and over every dialog.
class VoiceBar extends StatelessWidget {
  const VoiceBar({super.key, required this.store});
  final Store store;

  @override
  Widget build(BuildContext context) {
    final s = store.state;
    final voice = s.voice;
    final mine = voice?.mine;
    final people = voice?.together ?? const [];
    final on = s.mic == MicShown.sending;
    final noSpeaker =
        s.waitsForSpeaker && mine?.sound == VoiceSoundDto.starting;
    final width = MediaQuery.sizeOf(context).width;
    final narrow = width < 800;
    Widget words(String id, String text, {Color? color}) => Semantics(
      identifier: id,
      container: true,
      liveRegion: true,
      child: Text(
        text,
        style: TextStyle(
          color: color ?? Lalia.text,
          fontSize: 14,
          fontWeight: FontWeight.w500,
        ),
      ),
    );
    Widget notice(String text) => SingleChildScrollView(
      child: Row(
        // The button stands at the first of many lines.
        crossAxisAlignment: CrossAxisAlignment.baseline,
        textBaseline: TextBaseline.alphabetic,
        children: [
          Expanded(child: words('voice-notice', text, color: Lalia.warning)),
          if (s.voiceFailed)
            TextButton(
              onPressed: () => store.dispatch(const RetryVoice()),
              child: const Text('Try again'),
            )
          else
            TextButton(
              onPressed: () => store.dispatch(const DismissVoiceNotice()),
              child: const Text('Dismiss'),
            ),
        ],
      ),
    );
    Widget lasting(
      List<Widget> audio,
      String? problem,
    ) => SingleChildScrollView(
      // Start at the microphone and Leave even if the words fill the bar.
      reverse: true,
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          if (noSpeaker)
            words(
              'voice-speaker',
              'No speaker right now. You can choose one under Audio.',
              color: Lalia.warning,
            ),
          if (store.film case final film? when s.filmHidden)
            FilmView(
              store,
              film,
              key: const ValueKey('small-film'),
              place: FilmPlace.small,
            ),
          // That nobody hears me stands next to the buttons, where it is seen
          // first. A notice needs the room, and the state below says it in short.
          if (s.unheard case final why? when s.voiceNotice == null)
            words(
              'voice-unheard',
              _unheard(why, s.missingMicrophone),
              color: Lalia.warning,
            )
          else if (s.microphoneCame)
            words(
              'voice-unheard',
              'There is a microphone now.'
                  '${s.holdsToTalk ? '' : ' Unmute to be heard.'}',
              color: Lalia.warning,
            ),
          if (mine != null)
            Wrap(
              // A notice that comes above must not close what is open here.
              key: const ValueKey('controls'),
              alignment: WrapAlignment.spaceBetween,
              spacing: Lalia.gap,
              // Many lines of large words beside the buttons: these stand at
              // the last one, where the bar starts, and not in the middle.
              crossAxisAlignment: narrow
                  ? WrapCrossAlignment.center
                  : WrapCrossAlignment.end,
              children: [
                // Long words take a second line before they push the
                // buttons, and what these open, to the other side.
                ConstrainedBox(
                  constraints: BoxConstraints(
                    // A single line is as high as they are.
                    minHeight: narrow ? 0 : kMinInteractiveDimension,
                    maxWidth: narrow ? double.infinity : width / 2,
                  ),
                  child: Align(
                    alignment: Alignment.centerLeft,
                    widthFactor: 1,
                    heightFactor: 1,
                    child: words(
                      'voice-status',
                      [
                        if (voice!.film case final film?)
                          // The row above names it.
                          if (s.filmHidden) ...[] else s.filmName(film)
                        else
                          s.labelName(voice.place!),
                        _mic(s),
                        ?switch (mine.sound) {
                          VoiceSoundDto.starting =>
                            noSpeaker ? null : 'Starting sound…',
                          VoiceSoundDto.running => null,
                          VoiceSoundDto.listenOnly =>
                            s.unheard == null ? 'Listen only' : null,
                        },
                        if (people.isEmpty) 'Waiting for others',
                        ?problem,
                      ].join(' · '),
                      color: on ? Lalia.accent : null,
                    ),
                  ),
                ),
                Wrap(
                  crossAxisAlignment: WrapCrossAlignment.center,
                  children: [
                    _people(store, people),
                    MicButtons(store),
                    // A film is what this room looks at.
                    if (DesktopMedia.current.shareScreen &&
                        mine.share == null &&
                        voice.film == null)
                      _button(
                        store,
                        'Share a screen or window',
                        Icons.screen_share_outlined,
                        const ShareScreen(),
                      )
                    else if (mine.share != null)
                      _button(
                        store,
                        'Stop sharing',
                        Icons.stop_screen_share_outlined,
                        const StopShare(),
                        color: Lalia.accent,
                      ),
                    _button(
                      store,
                      'Leave',
                      Icons.call_end,
                      const LeaveVoice(),
                      color: Lalia.danger,
                    ),
                    ...audio,
                  ],
                ),
              ],
            ),
        ],
      ),
    );
    // What is new never scrolls away, and leaves a low bar to the buttons.
    Widget controls(List<Widget> audio, String? problem) => LayoutBuilder(
      builder: (context, room) => Column(
        mainAxisSize: MainAxisSize.min,
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          if (s.voiceNotice case final text?)
            ConstrainedBox(
              constraints: BoxConstraints(
                maxHeight: room.maxHeight / (mine == null ? 1 : 3),
              ),
              child: notice(text),
            ),
          Flexible(child: lasting(audio, problem)),
        ],
      ),
    );
    return VoiceMenuBar(
      child: Material(
        color: Lalia.panelRaised,
        child: Padding(
          padding: const EdgeInsets.symmetric(
            horizontal: Lalia.gap,
            vertical: 2,
          ),
          child: s.hasSound && mine != null
              ? VoiceAudio(
                  key: ValueKey(mine.join),
                  effectsOff: s.channelPrefs.effectsOff,
                  mark: s.channelPrefs.speechMark,
                  applyMutes: s.holdsToTalk,
                  onEvent: store.dispatch,
                  settings: (devices, runner, level) =>
                      VoiceSettings(store, devices, runner, level),
                  controls: controls,
                )
              : controls(const [], null),
        ),
      ),
    );
  }
}
