import 'core.dart';
import 'frb/api/voice.dart';
import 'share.dart';

export 'frb/api/voice.dart'
    show
        FilmIdDto,
        FilmSignDto,
        FilmStepDto,
        FilmWaitsDto,
        MyFilmDto,
        MyShareDto,
        MySoundDto,
        SharedWindowDto,
        SoundAppDto,
        MyVoiceDto,
        StreamDto,
        StreamStateDto,
        VoiceMicDto,
        VoiceNoticeDto,
        VoiceNoticeKindDto,
        VoiceOutgoingDto,
        VoicePersonDto,
        VoiceSoundDto,
        VoiceUnheardDto,
        VoiceWayDto;

/// A posted film: its chat, its message, and the number of its file there. For
/// one in a shared folder see `FolderStore.filmOf`.
typedef PostedFilm = (String chat, String item, int part);

/// All of voice, as the core last told it. The next one replaces it. The
/// chats have the names that the screens use.
typedef VoiceView = ({
  MyVoiceDto? mine,

  /// The chat of [mine]. Null in the room of a film.
  String? place,

  /// The film of [mine], in a room of its own.
  PostedFilm? film,

  /// The others, by chat. A chat with nobody else in it is left out.
  Map<String, List<VoicePersonDto>> places,

  /// The same for the rooms of films.
  Map<PostedFilm, List<VoicePersonDto>> films,

  /// How their senders named the films of these rooms. One that has not
  /// arrived here is left out.
  Map<PostedFilm, String> filmNames,
  VoiceNoticeDto? notice,

  /// How the next join starts, and what opens my microphone in this one.
  VoiceWayDto way,

  /// I closed my microphone myself, which the next join keeps.
  bool muted,

  /// False once a join has shown that this build has no sound worker.
  bool hasWorker,
});

extension VoicePeople on VoiceView {
  /// The others where I am.
  List<VoicePersonDto> get together =>
      (film == null ? places[place] : films[film]) ?? const [];

  Iterable<VoicePersonDto> get everybody =>
      places.values.followedBy(films.values).expand((there) => there);
}

/// In the order used by the local sound worker. Keep new fields at the end.
enum VoiceEffect {
  echo('echoControl'),
  noise('suppressNoise'),
  level('automaticVolume'),
  positional('positionalAudio'),
  strong('strongNoise');

  const VoiceEffect(this.key);
  final String key;

  /// What is off until somebody switches it on.
  static const offAtFirst = {echo};
}

enum NoiseChoice {
  none,
  simple,
  strong;

  Map<VoiceEffect, bool> get switches => {
    VoiceEffect.noise: this != none,
    VoiceEffect.strong: this != simple,
  };
}

/// What a person can do. The next view says what came of it.
sealed class VoiceDeed {
  const VoiceDeed();
}

/// As [VoiceView.way] and [VoiceView.muted] say. Leaves any other place.
final class JoinVoice extends VoiceDeed {
  const JoinVoice(this.chat);
  final String chat;
}

/// As [JoinVoice], but into the room of a film.
final class JoinFilm extends VoiceDeed {
  const JoinFilm(this.film);
  final PostedFilm film;
}

/// The film goes on, or stands, from [positionMs] at [atUs], for everybody in
/// the room of [join]. [atUs] is on the clock [VoiceCore.filmClock].
final class PressFilm extends VoiceDeed {
  const PressFilm(
    this.join, {
    required this.playing,
    required this.positionMs,
    required this.atUs,
    required this.speed,
  });
  final BigInt join;
  final bool playing;
  final int positionMs, atUs, speed;
}

/// What the others see beside my name. [loaded] is in percent.
final class SignFilm extends VoiceDeed {
  const SignFilm(this.join, this.sign, {this.loaded = 0});
  final BigInt join;
  final FilmSignDto? sign;
  final int loaded;
}

final class LeaveVoice extends VoiceDeed {
  const LeaveVoice();
}

enum HoldSource { button, key, global }

/// Both edges carry the same identity, even if release overtakes the press.
class HoldPress {
  const HoldPress(this.join, this.binding, this.source, this.number);
  final BigInt join;
  final int binding, number;
  final HoldSource source;
}

final class Talk extends VoiceDeed {
  const Talk(this.press, {this.downUs = 0});
  final HoldPress press;
  BigInt get join => press.join;

  /// Only for a global shortcut: monotonic time at entry to the runner.
  final int downUs;
}

/// Close my microphone, or open it again, in the other two ways.
final class MuteMic extends VoiceDeed {
  const MuteMic(this.join, {required this.on});
  final BigInt join;
  final bool on;
}

/// It never opens a microphone that is muted.
final class ChooseWay extends VoiceDeed {
  const ChooseWay(this.way);
  final VoiceWayDto way;
}

/// The press ends.
final class Hush extends VoiceDeed {
  const Hush(this.press);
  final HoldPress press;
}

/// How loud I hear all devices of a person, 0 to 200, 100 as sent.
final class SetVolume extends VoiceDeed {
  const SetVolume(this.member, this.percent);
  final String member;
  final int percent;
}

/// Hear a person from -90 (left) to 90 degrees (right). Null: where there
/// is room.
final class PlacePerson extends VoiceDeed {
  const PlacePerson(this.member, this.degrees);
  final String member;
  final int? degrees;
}

/// Forget every place that I chose, also of people who are not here.
final class ResetPlaces extends VoiceDeed {
  const ResetPlaces();
}

/// Lets the person pick a screen in the dialog of their desktop.
final class ShareScreen extends VoiceDeed {
  const ShareScreen();
}

final class StopShare extends VoiceDeed {
  const StopShare();
}

/// Let the viewers of my screen hear this app as well, instead of any other.
/// Null: no sound.
final class ShareSound extends VoiceDeed {
  const ShareSound(this.app, {this.picked});
  final SoundAppDto? app;

  /// For a window chosen in the Mac picker, its offer key even for no sound.
  final String? picked;
}

/// How loud I hear the app that comes with the screen of [device], 0 to 200.
final class SetAppVolume extends VoiceDeed {
  const SetAppVolume(this.device, this.percent);
  final String device;
  final int percent;
}

/// Watch the screen of somebody in my place, instead of any other.
final class WatchStream extends VoiceDeed {
  const WatchStream(this.device, this.stream);
  final String device;
  final BigInt stream;
}

final class StopWatching extends VoiceDeed {
  const StopWatching();
}

/// Tell again what voice is, after an error.
final class ReadVoiceAgain extends VoiceDeed {
  const ReadVoiceAgain();
}

/// An app with a stream. [plays]: it is not paused, so this is what one hears.
/// [window]: surely the app of the window that was asked for.
typedef ListedApp = ({SoundAppDto app, bool plays, bool window});

/// Every app of this computer but Lalia. None is listed without a name.
const allApps = SoundAppDto(name: '', program: '');

/// A core with voice.
abstract interface class VoiceCore implements Core {
  /// For one listener. After an error I am in no place, and nothing comes
  /// before [ReadVoiceAgain]. Ends with the session.
  Stream<VoiceView> get voice;

  /// Null if this version of the app cannot show shared screens, and until
  /// that is known. [voice] tells again then.
  PictureDevice? get pictures;

  /// The apps of this computer that have a stream now. Null if this version
  /// of the app cannot share their sound. A PlatformException: the sound
  /// server is not there. [window] is the process that has a window.
  Future<List<ListedApp>?> soundApps({int? window});

  /// Done in the order of the calls.
  void doVoice(VoiceDeed deed);

  /// The clock of all steps, in microseconds. The player has the same one.
  int filmClock();
}
