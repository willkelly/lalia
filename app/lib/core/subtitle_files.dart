import 'core.dart';
import 'frb/api/subtitles.dart';
import 'voice.dart' show PostedFilm;

export 'frb/api/subtitles.dart'
    show SubtitleFileDto, SubtitleStateDto, SubtitleStreamDto;

/// One menu for the lifetime of an open film, even when its sound changes.
abstract interface class SubtitleStore implements Core {
  SubtitleFiles subtitlesFor(PostedFilm film);
}

typedef SubtitleFiles = ({
  int opening,
  Future<List<SubtitleFileDto>> Function() list,
  int Function(int number, List<String>? local) choose,
  List<SubtitleStreamDto> Function(int revision) streams,
  int Function(int revision, bool wanted) pictures,
  Future<SubtitleStateDto?> Function(int revision, SubtitleStateDto? known)
  next,
  void Function() close,
});
