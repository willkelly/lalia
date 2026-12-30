part of 'film.dart';

/// One film can have two players while the sound changes. Only the one
/// whose picture we see owns the menu, the drawing and the error message.
class FilmSubtitles {
  FilmSubtitles._(
    FilmDevice device,
    this._changed,
    this._read,
    this._save,
    this._open,
  ) {
    if (device case final SubtitleDevice output) {
      _device = output;
      _failures = output.subtitleFailures.listen(
        (failure) => _failed(failure.player, failure.serial),
      );
    }
  }

  final VoidCallback _changed;
  final SubtitleChoices Function()? _read;
  final ValueChanged<SubtitleChoices>? _save;
  final SubtitleFiles? Function()? _open;
  SubtitleFiles? _files;
  List<SubtitleFileDto> _names = const [];
  List<SubtitleTrack> _embedded = const [];
  _Languages? _languages;
  List<String>? _paths;
  int _dialog = 0;
  int _wanted = 0;
  _FileChoice? _file;
  SubtitleChoices get _choices => _read?.call() ?? const SubtitleChoices();
  SoundTrack? _sound;
  SubtitleDevice? _device;
  StreamSubscription<SubtitleFailure>? _failures;
  int? _player;
  int _serial = 0;
  int? _texture;
  int? _manual;
  int? _previous;
  int _number = 0;
  int _size = 100;
  bool _failedToShow = false;
  List<SubtitleTrack> _tracks = const [];

  List<SubtitleTrack> get tracks => _tracks;
  int get number => _number;
  int get size => _size;
  bool get canOpen => _files != null && _texture != null;
  bool get layerFailed => _failedToShow;
  bool get failed => layerFailed || (_wanted > _pads && _file?.failed == true);
  String? reason(int track) =>
      track == _wanted && track > _pads ? _file?.reason : null;
  String get failure => reason(_wanted) ?? 'These subtitles cannot be shown.';
  bool get manualFailure => failed && _manual != null && _manual != 0;
  int? get texture => number == 0 ? null : _texture;

  void _show(int player, PlayerSurface surface) {
    if (!surface.hasSubtitles || _device == null || player == _player) return;
    _player = player;
    _sound = surface.tracks.where((t) => t.number == surface.sound).firstOrNull;
    if (_files == null) unawaited(_beside());
    unawaited(_list(player));
  }

  Future<void> _beside() async {
    final List<SubtitleFileDto> names;
    try {
      final files = _files = _open?.call();
      if (files == null) return;
      names = await files.list();
    } catch (_) {
      // A missing list leaves the embedded tracks and file dialog usable.
      return;
    }
    if (_files == null) return;
    _names = names;
    if (_texture == null) return;
    _menu();
    if (_manual == null && !_failedToShow) _applyChoices();
    _changed();
  }

  void _menu() {
    final shared = [
      for (final (index, file) in _names.indexed)
        _languages!.track(_pads + index + 1, file),
    ];
    if (_paths case final paths?) {
      final local = SubtitleTrack(
        _local,
        file: lastName(paths.first),
        local: true,
      );
      shared.insert(shared.length == 50 ? 0 : shared.length, local);
    }
    final file = _file;
    if (file != null && file.streams.isNotEmpty) {
      final i = shared.indexWhere((t) => t.number == file.track);
      shared.removeAt(i);
      shared.insertAll(
        shared.length + file.streams.length > 50 ? 0 : i,
        file.streams,
      );
    }
    if (shared.length > 50) {
      final keep = shared.indexWhere((t) => t.number == _previous);
      if (keep >= 50) shared.insert(49, shared.removeAt(keep));
    }
    _tracks = [..._embedded, ...shared.take(50)];
  }

  Future<void> _list(int player) async {
    try {
      final result = await _device!.subtitleTracks(player);
      if (_player != player) return;
      _embedded = result.tracks;
      _languages = _Languages(result.languages);
      _menu();
      if (result.texture < 0) {
        _failedToShow = true;
      } else {
        _texture = result.texture;
        _applyChoices();
      }
    } catch (_) {
      if (_player != player) return;
      _failedToShow = true;
    }
    _changed();
  }

  // The first profile read can finish after the first picture. Keep a
  // choice made in the meantime, including a deliberate Off.
  void preferencesLoaded() {
    if (_texture != null && !_failedToShow && _applyChoices()) _changed();
  }

  bool _applyChoices() {
    final saved = _choices;
    final wanted = _manual ?? saved.start(_sound, tracks);
    final chosen = tracks
        .where((t) => t.number == wanted && t.playable)
        .firstOrNull;
    final scale = saved.size ?? _size;
    final changed = _size != scale;
    _size = scale;
    return _select(chosen, resize: changed) || changed;
  }

  void _close(int player) {
    if (_player != player) return;
    _player = _texture = null;
    _embedded = const [];
    _tracks = const [];
    _number = 0;
    _failedToShow = false;
  }

  void _end() {
    ++_dialog;
    _offsets.clear();
    _file = null;
    _paths = null;
    _names = const [];
    final files = _files;
    _files = null;
    unawaited(_failures?.cancel());
    _failures = null;
    files?.close();
  }

  bool canChoose(SubtitleTrack t) => _texture != null && t.playable;

  void toggle() {
    if (_number != 0 || _wanted > _pads) return choose(0);
    final previous = tracks.where((t) => t.number == _previous && canChoose(t));
    final next =
        previous.firstOrNull?.number ?? _choices.turnOn(_sound, tracks);
    if (next != 0) choose(next);
  }

  void choose(int track) {
    if (_player == null) return;
    final selected = tracks
        .where((t) => t.number == track && canChoose(t))
        .firstOrNull;
    if (track != 0 && selected == null) return;
    ++_dialog;
    _manual = track;
    // Off dismisses a failed drawing, but an unavailable layer still
    // needs its explanation beside the disabled tracks.
    if (_texture != null) _failedToShow = false;
    _select(selected, manual: true);
    _changed();
  }

  Future<void> fromFile(Future<List<String>?> Function() pick) async {
    if (!canOpen) return;
    final dialog = ++_dialog;
    final paths = await pick();
    if (paths == null || paths.isEmpty || dialog != _dialog || _files == null) {
      return;
    }
    final index = paths.where((p) => p.toLowerCase().endsWith('.idx'));
    final pictures = paths.where((p) => p.toLowerCase().endsWith('.sub'));
    _paths = paths.length == 2 && index.length == 1 && pictures.length == 1
        ? [index.single, pictures.single]
        : paths;
    _file = null;
    _menu();
    _manual = _local;
    _failedToShow = false;
    _select(tracks.firstWhere((t) => t.local), manual: true, replace: true);
    _changed();
  }

  bool _select(
    SubtitleTrack? track, {
    bool manual = false,
    bool resize = false,
    bool replace = false,
  }) {
    final wanted = track?.number ?? 0;
    final save = manual ? SubtitleChoices.remember(_sound, track) : null;
    _wanted = wanted;
    if (wanted != 0) _previous = wanted;
    var next = wanted;
    if (wanted > _pads) {
      final old = _file;
      if (replace ||
          old == null ||
          old.track != _source(wanted) ||
          (manual && old.failed)) {
        final choice = _file = _FileChoice(_source(wanted), save);
        if (old != null && old.streams.isNotEmpty) _menu();
        unawaited(_load(_files!, choice));
      } else if (!old.ready) {
        if (manual) old.save = save;
        if (old.state == SubtitleStateDto.indexed) _pictures(old);
      }
      if (!_file!.ready) next = 0;
    } else if (_file != null && !_file!.ready) {
      final file = _file!;
      try {
        if (file.streams.isEmpty || file.failed) {
          _file = null;
          _files!.choose(0, null);
          if (file.streams.isNotEmpty) _menu();
        } else if (file.state != SubtitleStateDto.indexed) {
          final rev = _files!.pictures(file.revision!, false);
          file.state = rev == file.revision
              ? SubtitleStateDto.ready
              : SubtitleStateDto.indexed;
          file.revision = rev;
          file.save = null;
        }
      } catch (_) {
        // A session that has ended already releases all pending choices.
      }
    }
    final redraw = manual || next != _number || (resize && next != 0);
    _number = next;
    if (redraw && _texture != null) _send();
    if (save != null && next == wanted) _save?.call(save);
    return redraw;
  }

  Future<void> _load(SubtitleFiles files, _FileChoice choice) async {
    final local = choice.track == _local;
    try {
      if (local && _paths!.length == 1) {
        final name = _paths!.first.toLowerCase();
        if (name.endsWith('.idx') || name.endsWith('.sub')) {
          files.choose(0, null);
          final other = name.endsWith('.idx') ? '.sub' : '.idx';
          choice.problem = 'Select the matching $other file too';
          return;
        }
      }
      choice.revision = files.choose(
        local ? 0 : choice.track - _pads,
        local ? _paths : null,
      );
    } catch (_) {
      choice.state = SubtitleStateDto.unreadable;
      return;
    }
    await _watchFile(files, choice);
  }

  void _pictures(_FileChoice file) {
    try {
      file.revision = _files!.pictures(file.revision!, true);
      file.state = SubtitleStateDto.loading;
      unawaited(_watchFile(_files!, file));
    } catch (_) {
      file.state = SubtitleStateDto.unreadable;
    }
  }

  void _indexed(SubtitleFiles files, _FileChoice choice) {
    final track = choice.track;
    final file = track == _local
        ? SubtitleTrack(track, file: lastName(_paths!.first), local: true)
        : _languages!.track(track, _names[track - _pads - 1]);
    final streams = [
      for (final stream in files.streams(choice.revision!))
        _languages!.stream(file, stream),
    ];
    if (streams.isEmpty) {
      choice.state = SubtitleStateDto.unreadable;
      return;
    }
    choice.streams = streams;
    _menu();
    final manual = _manual != null;
    final wanted = _manual ?? _choices.start(_sound, streams);
    final selected =
        streams.where((t) => t.number == wanted).firstOrNull ??
        (manual ? streams.first : null);
    if (selected == null) {
      _wanted = 0;
      _previous = null;
      return;
    }
    if (manual) {
      _manual = selected.number;
      choice.save = SubtitleChoices.remember(_sound, selected);
    }
    _previous = _wanted = selected.number;
    _pictures(choice);
  }

  Future<void> _watchFile(SubtitleFiles files, _FileChoice choice) async {
    final revision = choice.revision!;
    while (_file == choice && !choice.ready && !choice.failed) {
      SubtitleStateDto? state;
      try {
        state = await files.next(revision, choice.state);
      } catch (_) {
        // The core can stop while this file waits.
      }
      if (_file != choice || choice.revision != revision) return;
      choice.state = state ?? SubtitleStateDto.unreadable;
      if (choice.track == _local &&
          _paths!.length > 1 &&
          choice.state == SubtitleStateDto.unreadable &&
          choice.streams.isEmpty) {
        choice.problem = 'Choose one subtitle file or a matching .idx and .sub';
      }
      if (choice.state == SubtitleStateDto.indexed) {
        try {
          _indexed(files, choice);
        } catch (_) {
          choice.state = SubtitleStateDto.unreadable;
        }
        _changed();
        return;
      }
      if (choice.ready && _source(_wanted) == choice.track) {
        if (_texture != null) {
          _number = _wanted;
          _send();
        }
        if (choice.save case final changes?) _save?.call(changes);
      }
      _changed();
    }
  }

  // Tenths of a film second. The pad and shared file numbers are stable
  // for this opening. The dialog reuses one number for different files.
  final _offsets = <(int, String?), int>{};
  (int, String?) get _track =>
      (_number, _source(_number) == _local ? _paths?.first : null);
  int get timing => _offsets[_track] ?? 0;

  void setTiming(int tenths) {
    final next = tenths.clamp(-600, 600);
    if (_number == 0 || next == timing) return;
    _offsets[_track] = next;
    _send();
    _changed();
  }

  void resize(int percent) {
    if (_number == 0 || !subtitleSizes.contains(percent)) return;
    _size = percent;
    _send();
    _save?.call(SubtitleChoices(size: percent));
    _changed();
  }

  // The pane can remain mounted behind the fullscreen view.
  final _views =
      <Object, ({bool fullscreen, int width, int height, int lift})>{};
  (int, int, int)? _last;

  void layout(
    Object view, {
    required bool fullscreen,
    required int width,
    required int height,
    int lift = 0,
  }) {
    if (width <= 0 || height <= 0) return hide(view);
    final scale = min(1.0, 4096 / max(width, height));
    _views[view] = (
      fullscreen: fullscreen,
      width: max(1, (width * scale).round()),
      height: max(1, (height * scale).round()),
      lift: (lift.clamp(0, height) * scale).round(),
    );
    _resize();
  }

  void hide(Object view) {
    if (_views.remove(view) != null) _resize();
  }

  void _resize() {
    final top = _views.values.where((v) => v.fullscreen).lastOrNull;
    final view = top ?? _views.values.lastOrNull;
    final next = (view?.width ?? 0, view?.height ?? 0, view?.lift ?? 0);
    if (next == _last) return;
    _last = next;
    if (_number != 0) _send();
  }

  void _send() {
    final player = _player;
    if (player == null || _texture == null) return;
    final (width, height, lift) = _last ?? (0, 0, 0);
    final serial = ++_serial;
    unawaited(
      _device!
          .subtitle(
            player,
            track: _number > _pads ? 0 : _number,
            source: _number > _pads
                ? (
                    opening: _files!.opening,
                    revision: _file!.revision!,
                    stream: _stream(_number),
                  )
                : null,
            width: width,
            height: height,
            offsetMs: timing * 100,
            lift: lift,
            size: _size,
            serial: serial,
          )
          .catchError((Object _) => _failed(player, serial)),
    );
  }

  void _failed(int player, int serial) {
    if (_player != player || _serial != serial || _number == 0) return;
    _number = 0;
    _failedToShow = true;
    _changed();
  }
}
