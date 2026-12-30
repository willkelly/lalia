import '../core/player_device.dart';

const subtitleSizes = [75, 100, 125, 150, 200];

typedef SubtitlePreference = ({String language, bool forced, bool hearing});

/// Only deliberate choices. Null for a sound language means Off; an
/// absent key means we may still use a film's single marked default.
class SubtitleChoices {
  const SubtitleChoices({this.bySound = const {}, this.last, this.size});

  final Map<String, SubtitlePreference?> bySound;
  final SubtitlePreference? last;
  final int? size;

  SubtitleChoices withChanges(SubtitleChoices changes) => SubtitleChoices(
    bySound: {...bySound, ...changes.bySound},
    last: changes.last ?? last,
    size: changes.size ?? size,
  );

  static bool _known(String? code) =>
      code != null &&
      code != 'und' &&
      code.length <= 35 &&
      RegExp(r'^[a-zA-Z]{2,3}(-[a-zA-Z0-9]+)*$').hasMatch(code);

  static SubtitleChoices? remember(SoundTrack? sound, SubtitleTrack? track) {
    final code = sound?.language;
    if (!_known(code) || sound!.commentary) return null;
    if (track == null) return SubtitleChoices(bySound: {code!: null});
    if (track.local || !_known(track.language) || track.commentary) return null;
    final choice = (
      language: track.language!,
      forced: track.forced,
      hearing: track.hearing,
    );
    return SubtitleChoices(bySound: {code!: choice}, last: choice);
  }

  // A Matroska track can say en-US even when the sound just says en.
  // Match within the right kind of track, keeping saved choices exact.
  static Iterable<SubtitleTrack> _inLanguage(
    Iterable<SubtitleTrack> tracks,
    String code,
  ) {
    final exact = tracks.where((t) => t.language == code);
    if (exact.isNotEmpty || !_known(code)) return exact;
    String primary(String tag) => tag.split('-').first.toLowerCase();
    final language = primary(code);
    return tracks.where(
      (t) => _known(t.language) && primary(t.language!) == language,
    );
  }

  int start(SoundTrack? sound, List<SubtitleTrack> tracks) {
    final code = sound?.language;
    if (!_known(code) || sound!.commentary) return 0;
    final embedded = tracks.where((t) => t.file == null);
    final ordinary = embedded.where((t) => t.playable && !t.commentary);
    final saved = bySound[code];
    if (saved != null) {
      for (final source in [
        ordinary,
        tracks.where(
          (t) => t.file != null && !t.local && t.playable && !t.commentary,
        ),
      ]) {
        final matches = _inLanguage(
          source.where((t) => t.forced == saved.forced),
          saved.language,
        );
        if (matches.isNotEmpty) {
          return matches
                  .where((t) => t.hearing == saved.hearing)
                  .firstOrNull
                  ?.number ??
              matches.first.number;
        }
      }
    }
    if (!bySound.containsKey(code) || saved?.forced == false) {
      final defaults = embedded.where((t) => t.isDefault);
      if (defaults.length == 1) {
        final t = defaults.single;
        if (t.playable &&
            !t.commentary &&
            _known(t.language) &&
            _inLanguage([t], code!).isEmpty) {
          return t.number;
        }
      }
    }
    final signs = ordinary.where((t) => t.forced);
    return _inLanguage(signs, code!).firstOrNull?.number ?? 0;
  }

  int turnOn(SoundTrack? sound, List<SubtitleTrack> tracks) {
    final playable = tracks.where((t) => t.playable);
    final full = playable.where((t) => !t.forced && !t.commentary);
    for (final code in [
      last?.language,
      'en',
      sound?.language,
      full.firstOrNull?.language,
    ]) {
      if (code == null) continue;
      final matches = _inLanguage(full, code);
      if (matches.isEmpty) continue;
      final hearing = last?.hearing ?? false;
      return matches.where((t) => t.hearing == hearing).firstOrNull?.number ??
          matches.first.number;
    }
    return full.firstOrNull?.number ?? playable.firstOrNull?.number ?? 0;
  }

  bool get isEmpty => bySound.isEmpty && last == null && size == null;

  Map<String, Object?> toJson() {
    Object encode(SubtitlePreference? p) =>
        p == null ? 'off' : [p.language, p.forced, p.hearing];
    return {
      for (final entry in bySound.entries) entry.key: encode(entry.value),
      if (last != null) 'last': encode(last),
      if (size != null) 'size': size,
    };
  }

  // Unrecognised entries stay on disk, even alongside known languages.
  static SubtitleChoices read(Object? value) {
    if (value is! Map<String, Object?>) return const SubtitleChoices();
    final bySound = <String, SubtitlePreference?>{};
    SubtitlePreference? last;
    for (final MapEntry(:key, :value) in value.entries) {
      if (value case [
        final String code,
        final bool forced,
        final bool hearing,
      ]) {
        if (!_known(code)) continue;
        final choice = (language: code, forced: forced, hearing: hearing);
        if (key == 'last') last = choice;
        if (_known(key)) bySound[key] = choice;
      } else if (value == 'off' && _known(key)) {
        bySound[key] = null;
      }
    }
    final size = value['size'];
    return SubtitleChoices(
      bySound: bySound,
      last: last,
      size: size is int && subtitleSizes.contains(size) ? size : null,
    );
  }
}
