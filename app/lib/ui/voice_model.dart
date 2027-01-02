part of 'model.dart';

// The states are in "The screens on the new core" of doc/voice.md.

sealed class VoiceEvent extends UiEvent {
  const VoiceEvent();
}

class VoiceTold extends VoiceEvent {
  const VoiceTold(this.view);
  final VoiceView view;
}

/// The session has closed, or for [error] the app hears nothing more.
class VoiceEnded extends VoiceEvent {
  const VoiceEnded([this.error]);
  final Object? error;
}

/// The core did not take what was asked. Only a frame says what holds now.
class VoiceRefused extends VoiceEvent {
  const VoiceRefused();
}

class DoVoice extends VoiceEvent {
  const DoVoice(this.deed);
  final VoiceDeed deed;
}

/// The talk key or the button went down. [by] tells one press from another.
class HoldTalk extends VoiceEvent {
  const HoldTalk(this.by) : source = HoldSource.button, downUs = 0;
  const HoldTalk.key(this.by) : source = HoldSource.key, downUs = 0;
  const HoldTalk.global(int generation, this.downUs)
    : by = (shortcut: generation),
      source = HoldSource.global;
  final Object by;
  final HoldSource source;
  final int downUs;
}

/// A test registration can never open the microphone.
class ChoosingTalk extends VoiceEvent {
  const ChoosingTalk(this.active);
  final bool active;
}

/// Only the owner of the current registration may arm or disarm it.
class TalkShortcut extends VoiceEvent {
  const TalkShortcut(this.join, this.generation);
  final BigInt join;
  final int? generation;
}

class LetGo extends VoiceEvent {
  const LetGo(this.by);
  final Object by;
}

class DismissVoiceNotice extends VoiceEvent {
  const DismissVoiceNotice();
}

/// After an error of [VoiceEnded].
class RetryVoice extends VoiceEvent {
  const RetryVoice();
}

/// The worker is capturing, including silence. Zero when capture ends.
class VoiceCapture extends VoiceEvent {
  const VoiceCapture(this.opening);
  final int opening;
}

/// The devices whose sound arrives just now.
class VoiceHears extends VoiceEvent {
  const VoiceHears(this.devices);
  final Set<String> devices;
}

/// Not I but the system chose the microphone [name].
class MicrophoneMoved extends VoiceEvent {
  const MicrophoneMoved(this.name);
  final String name;
}

/// What the sound worker sees of the devices.
class DevicesListed extends VoiceEvent {
  const DevicesListed({
    required this.join,
    required this.microphones,
    required this.speaker,
    this.missing,
  });

  final BigInt join;

  /// Whether this computer has any. Null: the worker cannot tell.
  final bool? microphones;

  /// The microphone that I chose, if it is not connected.
  final String? missing;

  /// False: the call waits for one.
  final bool speaker;
}

/// Why only the light noise suppression is heard.
enum NoiseGaveUp { tooSlow, broken }

class NoiseTold extends VoiceEvent {
  const NoiseTold(this.gaveUp);
  final NoiseGaveUp? gaveUp;
}

/// What a person must know of their own microphone.
enum MicShown { off, starting, listening, sending }

class SendVoice extends Effect {
  const SendVoice(this.deed);
  final VoiceDeed deed;
}

extension VoiceControls on UiState {
  String get talkLabel => 'F${channelPrefs.talk.key}';

  /// Each desktop trial builds its own native sound worker.
  bool get hasSound => DesktopMedia.current.sound && (voice?.hasWorker ?? true);

  /// Capture can precede the node's answer. Only the node knows whether
  /// a listener's transport took any sound from this opening.
  MicShown get mic {
    final mine = voice?.mine;
    if (mine == null) return MicShown.off;
    if (_capturing > _micOpening ||
        _capturing == mine.opening && mine.mic == VoiceMicDto.opening) {
      return MicShown.listening;
    }
    return switch (mine.mic) {
      VoiceMicDto.off => MicShown.off,
      VoiceMicDto.opening => MicShown.starting,
      VoiceMicDto.on_ when mine.outgoing == VoiceOutgoingDto.sending =>
        MicShown.sending,
      VoiceMicDto.on_ => MicShown.listening,
    };
  }

  ({String words, bool warning})? get outgoingProblem {
    if (mic != MicShown.listening || _capturing > _micOpening) return null;
    return switch (voice?.mine?.outgoing) {
      VoiceOutgoingDto.alone => (words: 'Nobody else here', warning: false),
      VoiceOutgoingDto.noConnection => (words: 'No connection', warning: true),
      VoiceOutgoingDto.stopped => (words: 'Sound stopped', warning: true),
      _ => null,
    };
  }

  bool get micOpen => mic == MicShown.listening || mic == MicShown.sending;

  Set<VoiceSign> get mySigns {
    final sends = mic == MicShown.sending;
    return voiceSigns(
      heard: sends,
      // Words say it when that is not my own choice.
      muted: !micOpen && unheard == null && (voice?.mine?.muted ?? false),
      streaming: voice?.mine?.share?.picking == false,
    );
  }

  Set<VoiceSign> signsOf(VoicePersonDto person) => voiceSigns(
    heard: speaking.contains(person.deviceHex),
    muted: person.muted,
    relayed: person.relayed,
    streaming: person.stream != null,
  );

  /// Why nobody hears me, while that is not my own choice.
  VoiceUnheardDto? get unheard {
    if (voice?.mine == null || mic != MicShown.off) return null;
    final why = voice!.mine!.unheard;
    return switch (_microphones) {
      _ when missingMicrophone != null => VoiceUnheardDto.noMicrophone,
      _ when why == VoiceUnheardDto.refused => why,
      false => VoiceUnheardDto.noMicrophone,
      true when why == VoiceUnheardDto.noMicrophone => null,
      _ => why,
    };
  }

  /// The core knows only that there was none when it asked.
  bool get microphoneCame =>
      voice?.muted == false &&
      unheard == null &&
      mic == MicShown.off &&
      voice?.mine?.unheard == VoiceUnheardDto.noMicrophone;

  /// The microphone opens only while something is held.
  bool get holdsToTalk => voice?.way == VoiceWayDto.hold;

  /// How many people are in voice anywhere, with me.
  int get inVoice =>
      (voice?.everybody.length ?? 0) + (voice?.mine == null ? 0 : 1);

  /// For a screen reader, where the rooms themselves are not in sight.
  String get inVoiceWords => [
    '${_people(inVoice)} in voice',
    if (voice?.mine != null) 'you are here',
  ].join(', ');

  bool canJoinVoice(String chat) =>
      hasSound && voice != null && voice!.place != chat && _open(chat);

  /// Whoever is there when a channel is archived stays, as others may not know
  /// of it yet.
  bool _open(String chat) =>
      coreStopped == null && core.chats.any((c) => c.id == chat && !c.archived);
}

/// What the list says once above its chats, because it holds for all of them.
/// In a call it would seem to be about that one, and I have agreed to it.
String? voiceListWords(UiState s) {
  if (!s.hasSound) return noVoiceWords;
  final voice = s.voice;
  return voice != null &&
          voice.mine == null &&
          voice.places.keys.any(s.canJoinVoice)
      ? joinWords(s)
      : null;
}

/// The rooms of films, from the table of the row in 2.4 of
/// `doc/design/watch-together.md`.
extension FilmRooms on UiState {
  bool inFilm(PostedFilm film) => voice?.film == film;

  /// A film whose message has not arrived here has no name, and no room that
  /// I could join. Others know a film by its content, so one that is not read
  /// yet has no room either.
  bool canJoinFilm(PostedFilm film) =>
      !isUnreadFilm(film) && !inFilm(film) && canStartFilmIn(film.$1);

  bool canStartFilmIn(String chat) =>
      DesktopMedia.current.filmRooms &&
      hasSound &&
      voice != null &&
      _open(chat);

  /// Null as long as nobody else is there and I am not.
  String? watchWords(PostedFilm film) {
    final there = voice?.films[film] ?? const <VoicePersonDto>[];
    final who = _names(there);
    if (inFilm(film)) return ['You watch this', ?who].join(' with ');
    if (who == null) return null;
    final one = {for (final p in there) p.name}.length == 1;
    return '$who ${one ? 'watches' : 'watch'} this';
  }

  /// What a click into a room of voice costs me besides.
  String? get leaveWords {
    final voice = this.voice;
    if (voice?.mine == null) return null;
    final who = _names(voice!.together);
    return voice.film == null
        ? 'You leave the voice of ${labelName(voice.place!)}.'
        : '${['You leave the film', ?who].join(' with ')}.';
  }

  /// What the button into its room says.
  String joinFilmLabel(PostedFilm film) =>
      watchWords(film) == null ? 'Watch together' : 'Join';

  String get joinFilmWords => [?leaveWords, joinWords(this)].join(' ');

  String filmName(PostedFilm film) =>
      voice?.filmNames[film] ?? 'A video that has not arrived yet';
}

String _people(int n) => n == 1 ? '1 person' : '$n people';

/// What a screen reader says of a room in the list.
String voiceRoomWords(String name, int people, {required bool here}) =>
    'Voice room $name, ${_people(people)}${here ? ', you are here' : ''}';

String? _names(List<VoicePersonDto> people) {
  final names = {for (final p in people) p.name}.toList();
  return switch (names) {
    [] => null,
    [final one] => one,
    [...final first, final last] => '${first.join(', ')} and $last',
  };
}

/// What people say of their own player.
String? filmSignWords(VoicePersonDto person) => switch (person.sign) {
  // The whole file is there, and only the picture is not.
  FilmSignDto.loads when person.loaded == 100 => 'Catching up',
  FilmSignDto.loads => 'Loads ${person.loaded} %',
  FilmSignDto.paused => 'Paused for themselves',
  FilmSignDto.cannotPlay => 'Cannot play it',
  null => null,
};

/// Whether joining can open the microphone.
bool joinOpens(UiState s) =>
    s._microphones != false && !s.voice!.muted && !s.holdsToTalk;

/// Joining can open the microphone even before the first device list.
String joinWords(UiState s) {
  final mic = s._microphones;
  if (mic == false) return 'No microphone found: you can listen.';
  if (s.holdsToTalk) {
    return mic == null
        ? 'If you have a microphone, hold ${s.talkLabel} to talk.'
        : 'Your microphone is on only while you hold ${s.talkLabel}.';
  }
  if (s.voice!.muted) return 'You join muted.';
  final opening = mic == null
      ? 'If you have a microphone, it turns on.'
      : 'You join with your microphone on.';
  return s.voice!.way == VoiceWayDto.speak
      ? '$opening It sends when you speak.'
      : '$opening It sends all the time.';
}

/// What the icons at a name say. Each has a place of its own, in this order.
enum VoiceSign {
  relayed('Over a relay'),
  talking('Talking'),
  muted('Muted'),
  streaming('Shares a screen');

  const VoiceSign(this.words);
  final String words;
}

/// The table is in doc/voice.md, "The icons at a name".
Set<VoiceSign> voiceSigns({
  required bool heard,
  required bool muted,
  bool streaming = false,
  bool relayed = false,
}) => {
  if (relayed) VoiceSign.relayed,
  // The last packets may arrive after somebody has muted.
  if (heard && !muted) VoiceSign.talking,
  if (muted) VoiceSign.muted,
  if (streaming) VoiceSign.streaming,
};

/// The volumes and places that no frame of the core has shown yet, by member.
/// The next press counts from them, however late the core answers.
class _Tuning {
  const _Tuning({this.volumes = const {}, this.places = const {}});
  final Map<String, int> volumes;

  /// Null for the automatic one, which only the core knows.
  final Map<String, int?> places;

  _Tuning after(VoiceDeed deed, VoiceView told) => switch (deed) {
    SetVolume(:final member, :final percent) => _Tuning(
      volumes: {...volumes, member: percent},
      places: places,
    ),
    PlacePerson(:final member, :final degrees) => _Tuning(
      volumes: volumes,
      places: {...places, member: degrees},
    ),
    ResetPlaces() => _Tuning(
      volumes: volumes,
      places: {
        for (final p in told.everybody)
          if (p.memberIdHex.isNotEmpty) p.memberIdHex: null,
      },
    ),
    _ => this,
  }._without(told);

  /// What [told] has as I asked for it is done.
  _Tuning _without(VoiceView told) {
    if (volumes.isEmpty && places.isEmpty) return this;
    final people = {for (final p in told.everybody) p.memberIdHex: p};
    return _Tuning(
      volumes: {
        for (final MapEntry(:key, :value) in volumes.entries)
          if (people[key]?.volume != value) key: value,
      },
      places: {
        for (final MapEntry(:key, :value) in places.entries)
          if (people[key] case final p
              when p == null || (p.ownPlace ? p.place : null) != value)
            key: value,
      },
    );
  }

  VoiceView over(VoiceView told) {
    if (volumes.isEmpty && places.isEmpty) return told;
    VoicePersonDto person(VoicePersonDto p) {
      final id = p.memberIdHex, own = places[id];
      return VoicePersonDto(
        deviceHex: p.deviceHex,
        memberIdHex: id,
        name: p.name,
        mic: p.mic,
        muted: p.muted,
        relayed: p.relayed,
        volume: volumes[id] ?? p.volume,
        place: own ?? p.place,
        ownPlace: places.containsKey(id) ? own != null : p.ownPlace,
        stream: p.stream,
        sign: p.sign,
        loaded: p.loaded,
      );
    }

    return (
      mine: told.mine,
      place: told.place,
      film: told.film,
      places: {
        for (final MapEntry(:key, :value) in told.places.entries)
          key: [for (final p in value) person(p)],
      },
      films: {
        for (final MapEntry(:key, :value) in told.films.entries)
          key: [for (final p in value) person(p)],
      },
      filmNames: told.filmNames,
      notice: told.notice,
      way: told.way,
      muted: told.muted,
      hasWorker: told.hasWorker,
    );
  }
}

void _tune(UiState s, _Tuning tuning) {
  s._tuning = tuning;
  if (s._voiceTold case final told?) s.voice = tuning.over(told);
}

void _voiceEvent(UiState s, VoiceEvent event, List<Effect> effects) {
  switch (event) {
    case VoiceTold(:final view):
      final moved = view.mine?.join != s.voice?.mine?.join;
      if (moved || view.mine?.share == null) s.pickedChoice = null;
      s._voiceTold = view;
      _tune(s, s._tuning._without(view));
      s._micOpening = view.mine?.opening ?? s._micOpening;
      if (s.voiceFailed) {
        s.voiceFailed = false;
        s.voiceNotice = null;
      }
      // What was pressed may have left the screen with the old join, and
      // would never be let go.
      if (moved || !s.holdsToTalk) _disarmTalk(s, effects);
      if (moved) {
        s.speaking = const {};
        s._microphones = null;
        s.missingMicrophone = null;
        s.waitsForSpeaker = false;
        s.noiseGaveUp = null;
      }
      if (view.notice case final notice? when notice.number > s._noticed) {
        s._noticed = notice.number;
        s.voiceNotice = _noticeWords(notice, view);
      }
    case VoiceEnded(:final error):
      s.voice = s._voiceTold = null;
      s._microphones = null;
      s.pickedChoice = null;
      s._tuning = const _Tuning();
      s.speaking = const {};
      s.noiseGaveUp = null;
      _disarmTalk(s, effects);
      if (error != null) {
        s.voiceFailed = true;
        s.voiceNotice = 'Voice has stopped working. You are not in voice.';
      }
    case VoiceRefused():
      // It may have been one of these.
      _tune(s, const _Tuning());
      // Once voice has ended there is nothing to try again.
      if (s._voiceTold != null) {
        s.voiceNotice = 'That did not reach voice. Try again.';
      }
    case DoVoice(:final deed):
      final told = s._voiceTold;
      if (told == null) return;
      if (deed case ShareSound(picked: final key?, :final app)) {
        // A press for the previous window may arrive before the next paint.
        final picked = told.mine?.share?.window?.picked;
        if (key != picked?.program || app != null && app != picked) return;
        s.pickedChoice = (key: key, off: app == null);
      }
      _tune(s, s._tuning.after(deed, told));
      if (deed is ChooseWay && deed.way != told.way || deed is LeaveVoice) {
        _disarmTalk(s, effects);
      } else if (deed is ChooseWay) {
        // Choosing Hold again ends the press, not the registration.
        _letGo(s, effects);
      }
      final tuning =
          deed is SetVolume ||
          deed is PlacePerson ||
          deed is ResetPlaces ||
          deed is ChooseWay;
      if (!tuning) s.voiceNotice = null;
      effects.add(SendVoice(deed));
    case ChoosingTalk(:final active):
      if (s._choosingTalk == active) return;
      _disarmTalk(s, effects);
      s._choosingTalk = active;
    case TalkShortcut(:final join, :final generation):
      if (s.voice?.mine?.join != join || s._shortcut == generation) return;
      if (generation != null &&
          (s._choosingTalk || !s.holdsToTalk || s.coreStopped != null)) {
        return;
      }
      _disarmTalk(s, effects);
      s._shortcut = generation;
    case HoldTalk(:final by, :final source, :final downUs):
      final mine = s.voice?.mine;
      if (s._talking != null || s._choosingTalk || mine == null) return;
      if (!s.holdsToTalk) return;
      if (source == HoldSource.global) {
        if (by != (shortcut: s._shortcut)) return;
      } else if (!s.windowFocused || source == HoldSource.key && s.globalTalk) {
        return;
      }
      final press = HoldPress(mine.join, s._binding, source, ++s._pressNumber);
      s._talking = (by: by, press: press);
      s.voiceNotice = null;
      effects.add(SendVoice(Talk(press, downUs: downUs)));
    case LetGo(:final by):
      if (s.talking == by) _letGo(s, effects);
    case VoiceCapture(:final opening):
      final now = BigInt.from(opening);
      if (opening == 0 || now > s._capturing) s._capturing = now;
    case VoiceHears(:final devices):
      s.speaking = devices;
    case DevicesListed(:final microphones, :final missing, :final speaker):
      // The call can end before its panel leaves the screen.
      if (event.join != s.voice?.mine?.join) return;
      s._microphones = microphones;
      s.missingMicrophone = missing;
      s.waitsForSpeaker = !speaker;
    case NoiseTold(:final gaveUp):
      if (s.voice?.mine != null && s.channelPrefs.noise == NoiseChoice.strong) {
        s.noiseGaveUp = gaveUp;
      }
    case MicrophoneMoved(:final name):
      s.voiceNotice = 'Now using $name.';
    case DismissVoiceNotice():
      s.voiceNotice = null;
    case RetryVoice():
      if (s.voiceFailed) effects.add(const SendVoice(ReadVoiceAgain()));
  }
}

/// Whatever ends a press, the core is told.
void _letGo(UiState s, List<Effect> effects) {
  final held = s._talking;
  if (held == null) return;
  s._talking = null;
  effects.add(SendVoice(Hush(held.press)));
}

void _disarmTalk(UiState s, List<Effect> effects) {
  _letGo(s, effects);
  s._shortcut = null;
  s._binding++;
}

const noVoiceWords = 'This version of Lalia cannot do voice yet.';

String? _noticeWords(VoiceNoticeDto notice, VoiceView view) {
  final who = notice.name ?? 'Somebody';
  return switch (notice.kind) {
    VoiceNoticeKindDto.mutedBy => '$who muted you. You can talk again.',
    VoiceNoticeKindDto.removedBy => '$who removed you from voice.',
    VoiceNoticeKindDto.movedTo => 'Voice moved to your other device.',
    VoiceNoticeKindDto.noAccess => 'You have no access to voice here.',
    // The bar says why, for as long as it is so.
    VoiceNoticeKindDto.micFailed => null,
    VoiceNoticeKindDto.soundFailed when !view.hasWorker => noVoiceWords,
    VoiceNoticeKindDto.filmDeleted => 'The video was deleted.',
    VoiceNoticeKindDto.filmUnshared => folderFilmGone,
    VoiceNoticeKindDto.soundFailed => 'The sound stopped, so you left voice.',
    VoiceNoticeKindDto.shareFailed =>
      'You are not sharing: ${notice.reason ?? 'unknown reason'}.',
    VoiceNoticeKindDto.shareEnded =>
      'Sharing stopped: the window closed, or your desktop ended it.',
    VoiceNoticeKindDto.shareSoundFailed =>
      'The sound of the app stopped. You are still sharing.',
    VoiceNoticeKindDto.watchEnded => '$who stopped sharing.',
    VoiceNoticeKindDto.connectionLost =>
      'The connection was lost, so you left voice.',
  };
}
