/// The player that shows a film, as this app sees one.
///
/// A device opens one verified file, is told where it should be by
/// targets, and says what it then did in events.  Every target has a
/// revision that grows; an event names the revision it is about, so that
/// what a player says of an older target is known to be old.
library;

/// What a player is told to be doing: at [positionMs], moving at
/// [rateMilli] thousandths of normal speed or standing still.  One
/// target replaces the last, whatever that was.
class PlayerTarget {
  const PlayerTarget({
    required this.revision,
    required this.positionMs,
    required this.rateMilli,
    required this.playing,
  });

  final int revision;
  final int positionMs;
  final int rateMilli;
  final bool playing;

  @override
  bool operator ==(Object other) =>
      other is PlayerTarget &&
      other.revision == revision &&
      other.positionMs == positionMs &&
      other.rateMilli == rateMilli &&
      other.playing == playing;

  @override
  int get hashCode => Object.hash(revision, positionMs, rateMilli, playing);

  Map<String, Object?> toJson() => {
    'revision': revision,
    'position_ms': positionMs,
    'rate_milli': rateMilli,
    'playing': playing,
  };

  @override
  String toString() => 'PlayerTarget(${toJson()})';
}

/// Numbered from one, in the order the demuxer found them.
class SoundTrack {
  const SoundTrack(
    this.number, {
    this.playable = true,
    this.format,
    this.language,
    this.name,
    this.title,
    this.channels,
    this.isDefault = false,
    this.commentary = false,
  });

  final int number;
  final bool playable, isDefault, commentary;
  final String? format, language, name, title;
  final int? channels;
}

class SubtitleTrack {
  const SubtitleTrack(
    this.number, {
    this.playable = true,
    this.format,
    this.language,
    this.name,
    this.title,
    this.isDefault = false,
    this.commentary = false,
    this.forced = false,
    this.hearing = false,
    this.large = false,
    this.file,
    this.local = false,
  });

  final int number;
  final bool playable, isDefault, commentary, forced, hearing, large;
  final String? file;
  final bool local;
  final String? format, language, name, title;
}

typedef SubtitleFailure = ({int player, int serial});
typedef SubtitleList = ({
  int texture,
  List<SubtitleTrack> tracks,
  String languages,
});

typedef SubtitleSource = ({int opening, int revision, int? stream});

/// Optional. Neither a late list nor a drawing failure stops the film.
abstract interface class SubtitleDevice {
  Stream<SubtitleFailure> get subtitleFailures;
  Future<SubtitleList> subtitleTracks(int player);
  Future<void> subtitle(
    int player, {
    required int track,
    SubtitleSource? source,
    int offsetMs = 0,
    required int width,
    required int height,
    required int lift,
    required int size,
    required int serial,
  });
}

/// What `open` answers: where the picture is drawn and what it is.
class PlayerSurface {
  const PlayerSurface({
    required this.texture,
    required this.durationMs,
    required this.width,
    required this.height,
    this.audio,
    this.tracks = const [],
    this.sound,
    this.hasSubtitles = false,
  });

  final int texture;
  final int durationMs;
  final int width;
  final int height;

  /// What became of the file's sound: `available`, `silent` (it has
  /// sound and this device has nothing to play it on), `none`, or null
  /// from a device that does not say; another value is kept as it came
  /// and means as little as null.
  final String? audio;

  final List<SoundTrack> tracks;
  final int? sound;
  final bool hasSubtitles;
}

/// Something a player said, about [player] while [revision] was the
/// newest target it had taken.
sealed class PlayerEvent {
  const PlayerEvent(this.player, this.revision);
  final int player;
  final int revision;
}

/// Something a player said that says where it is: at [positionMs] at
/// [atMs] on this device's monotonic clock, moving at [rateMilli] or
/// not [playing].
sealed class PlayerReport extends PlayerEvent {
  const PlayerReport(
    super.player,
    super.revision, {
    required this.positionMs,
    required this.atMs,
    this.rateMilli = 1000,
    this.playing = false,
  });
  final int positionMs;
  final int atMs;
  final int rateMilli;
  final bool playing;
}

/// The player has reached the target [revision].  Said once for each
/// target it reaches (one replaced on the way is never reached), and
/// the one thing that can make a room `ready`.
class PlayerAligned extends PlayerReport {
  const PlayerAligned(
    super.player,
    super.revision, {
    required super.positionMs,
    required super.atMs,
    super.rateMilli,
    super.playing,
  });
}

/// Where the player is, said as its picture moves.
class PlayerPosition extends PlayerReport {
  const PlayerPosition(
    super.player,
    super.revision, {
    required super.positionMs,
    required super.atMs,
    super.rateMilli,
    super.playing,
  });
}

/// The player waits for data, and no longer does.
class PlayerStalled extends PlayerReport {
  const PlayerStalled(
    super.player,
    super.revision, {
    required super.positionMs,
    required super.atMs,
    super.rateMilli,
    super.playing,
  });
}

class PlayerResumed extends PlayerReport {
  const PlayerResumed(
    super.player,
    super.revision, {
    required super.positionMs,
    required super.atMs,
    super.rateMilli,
    super.playing,
  });
}

/// This computer cannot keep up with the sound at the speed that is set,
/// which has holes from here on.  Said once for each target.
class PlayerSlow extends PlayerReport {
  const PlayerSlow(
    super.player,
    super.revision, {
    required super.positionMs,
    required super.atMs,
    super.rateMilli,
    super.playing,
  });
}

/// The player has played to the end of the media.
class PlayerEnded extends PlayerReport {
  const PlayerEnded(
    super.player,
    super.revision, {
    required super.positionMs,
    required super.atMs,
    super.rateMilli,
    super.playing,
  });
}

/// The player failed and is gone; [kind] is one of [PlayerFailure]'s.
class PlayerBroke extends PlayerEvent {
  const PlayerBroke(super.player, super.revision, this.kind, {this.sound});
  final int? sound;
  final String kind;
}

/// Something said of a player that this version does not know: a newer
/// runner's.  It means nothing but that the player said something.
class PlayerOther extends PlayerEvent {
  const PlayerOther(super.player, super.revision);
}

/// Why a player did not do what it was asked.  [kind] is the device's
/// code (`unreadable`, `unsupported`, `sound` if its decoder failed at the
/// sound, `decoder` if the system lacks one for the picture,
/// `package` if a package that brings its own lacks one, `invalid`, `busy`,
/// `apart` if picture and sound are too far apart for the player's queues,
/// `closed`, `playback`, [asleep]), [absent] where there is no player on this
/// device, or one this version does not know, kept as it came.  Of the rest
/// only [format] for display and [sound] for recovery are kept.
class PlayerFailure implements Exception {
  const PlayerFailure(this.kind, {this.format, this.sound});
  final String kind;

  /// The device's name for the format that it cannot play, such as "AV1".
  final String? format;

  /// On a sound decoder failure before `open` could answer.
  final int? sound;

  static const String absent = 'absent';

  /// The computer goes to sleep, which closes every player.
  static const String asleep = 'asleep';

  /// The message with the film was deleted, or left this device.
  static const String gone = 'gone';

  /// The person stopped its download.
  static const String stopped = 'stopped';

  @override
  String toString() => 'PlayerFailure($kind)';
}

/// A film that the core can read. The player fetches it from the core by
/// [session] and [id], once, and learns no name or path. [drop] lets go of a
/// film that no player took, and does nothing else, however often. [gone]
/// ends when the film is no longer in the chat, and never if it stays.
/// [loads] is for one listener and ends with the player.
typedef Film = ({
  int session,
  int id,
  int size,
  void Function() drop,
  Future<void> gone,
  Stream<FilmLoad> loads,
});

/// How a film comes, in bytes: its player reads at [at], which [waits] if that
/// is not here, and up to [to] nothing is missing.
typedef FilmLoad = ({bool waits, int at, int to});

/// Plays a [Film].  Every failure is a [PlayerFailure].
abstract interface class FilmDevice {
  Stream<PlayerEvent> get events;

  /// Opens [film], paused, as [player]: a positive number never used before.
  Future<PlayerSurface> openFilm(
    int player,
    Film film,
    int revision, {
    int? sound,
    String? language,
    Set<int> skip = const {},
  });

  /// Capture before opening so a close racing a busy reply also counts.
  Future<void> get nextClose;
  Future<void> target(int player, PlayerTarget target);
  Future<void> close(int player);

  /// Whether the screen stays on, without a lock, for a film that runs.
  Future<void> keepAwake(bool on);
}

/// A player.  Every failure is a [PlayerFailure].
abstract interface class PlayerDevice {
  /// What the players say.  Listened to from before anything is opened
  /// for as long as the app runs: a device closes its players when
  /// nobody listens, and keeps nothing said to nobody.
  Stream<PlayerEvent> get events;

  /// Opens the file at [path], paused, as [player]: a positive number
  /// never used before.  [path] is a verified copy or stream capability;
  /// it is for playing here and is handed to nothing else. [stamp] is what
  /// the core knows that copy by, from the same answer as [path], if it
  /// gave one: the device refuses a file that is not the one stamped
  /// (`unreadable`).
  Future<PlayerSurface> open(
    int player,
    String path,
    int revision, {
    String? stamp,
  });

  /// Where [player] should be.  Revisions grow; an older one that comes
  /// late is ignored by the device.
  Future<void> target(int player, PlayerTarget target);

  Future<void> close(int player);
}
