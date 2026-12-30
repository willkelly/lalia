part of 'film.dart';

// The first hundred numbers belong to pads. These numbers identify a
// source in the opening's fixed list, even if the menu order changes.
const _pads = 100;
const _local = _pads + 51;

// The stream number in a DVD index is a five-bit ID. Keep it and the
// original file number stable when the menu expands or contracts.
int _source(int track) =>
    track <= _local ? track : _pads + 1 + (track - _local - 1) ~/ 32;
int? _stream(int track) => track <= _local ? null : (track - _local - 1) % 32;

class _Languages {
  _Languages(String table) {
    for (final row in table.split('\n')) {
      final names = row.split('\t');
      if (names.length < 2) continue;
      for (final name in names) {
        _names[name.toLowerCase()] = (names.first, names.last);
      }
    }
  }

  final _names = <String, (String, String)>{};

  SubtitleTrack stream(SubtitleTrack file, SubtitleStreamDto stream) {
    final tag = track(0, SubtitleFileDto(name: '', label: stream.language));
    return SubtitleTrack(
      _local + 1 + (file.number - _pads - 1) * 32 + stream.index,
      file: file.file,
      local: file.local,
      language: tag.language,
      name: tag.name,
      title: 'Stream ${stream.index + 1}',
      hearing: file.hearing,
      forced: file.forced,
      commentary: file.commentary,
    );
  }

  SubtitleTrack track(int number, SubtitleFileDto file) {
    final label = file.label.toLowerCase();
    final words = label.split(RegExp(r'[ ._\-]+'));
    final matches = <String, String>{};
    for (final word in label.split(RegExp(r'[ ._]+'))) {
      final parts = word.split('-');
      final language = _names[parts.first];
      if (language != null &&
          parts.length == 2 &&
          RegExp(r'^([a-z]{2}|[0-9]{3})$').hasMatch(parts.last) &&
          parts.last != 'cc') {
        matches['${language.$1}-${parts.last.toUpperCase()}'] = language.$2;
      } else {
        for (final part in parts) {
          if (part == 'cc' || part == 'sdh' || part == 'forced') continue;
          if (_names[part] case final found?) matches[found.$1] = found.$2;
        }
      }
    }
    final known = matches.length == 1;
    return SubtitleTrack(
      number,
      file: file.name,
      language: known ? matches.keys.single : null,
      name: known ? matches.values.single : null,
      hearing: words.contains('sdh') || words.contains('cc'),
      forced: words.contains('forced'),
      commentary: words.contains('commentary'),
    );
  }
}

/// One request or one complete file, shared by successive players. Keep a
/// complete file through Off, even when its original has since gone away.
class _FileChoice {
  _FileChoice(this.track, this.save);

  final int track;
  SubtitleChoices? save;
  int? revision;
  List<SubtitleTrack> streams = const [];
  String? problem;
  SubtitleStateDto state = SubtitleStateDto.loading;

  bool get ready => state == SubtitleStateDto.ready;
  bool get failed =>
      problem != null ||
      switch (state) {
        SubtitleStateDto.gone ||
        SubtitleStateDto.unreadable ||
        SubtitleStateDto.tooLarge => true,
        _ => false,
      };

  String? get reason =>
      problem ??
      switch (state) {
        SubtitleStateDto.loading => 'Loading',
        SubtitleStateDto.nobodyOnline => 'Nobody else is online',
        SubtitleStateDto.nobodyHasIt => 'Nobody online has it',
        SubtitleStateDto.noRoom => 'Not enough room',
        SubtitleStateDto.gone when track == _local =>
          'This file has changed. Choose it again.',
        SubtitleStateDto.gone => 'No longer shared',
        SubtitleStateDto.unreadable => 'This file cannot be read',
        SubtitleStateDto.tooLarge => 'Too large',
        SubtitleStateDto.ready || SubtitleStateDto.indexed => null,
      };
}
