part of 'film.dart';

/// One film can have two players while the sound changes. Only the one
/// whose picture we see owns the menu, the drawing and the error message.
class FilmSubtitles {
  FilmSubtitles._(FilmDevice device, this._changed, this._read, this._save) {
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
  bool get failed => _failedToShow;
  bool get manualFailure => failed && _manual != null && _manual != 0;
  int? get texture => number == 0 ? null : _texture;

  void _show(int player, PlayerSurface surface) {
    if (!surface.hasSubtitles || _device == null || player == _player) return;
    _player = player;
    _sound = surface.tracks.where((t) => t.number == surface.sound).firstOrNull;
    unawaited(_list(player));
  }

  Future<void> _list(int player) async {
    try {
      final result = await _device!.subtitleTracks(player);
      if (_player != player) return;
      _tracks = result.tracks;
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
    if (_texture != null && !failed && _applyChoices()) _changed();
  }

  bool _applyChoices() {
    final saved = _choices;
    final wanted = _manual ?? saved.start(_sound, tracks);
    final next = tracks.any((t) => t.number == wanted && t.playable)
        ? wanted
        : 0;
    final scale = saved.size ?? _size;
    if (_number == next && _size == scale) return false;
    final redraw = _number != 0 || next != 0;
    _size = scale;
    _number = next;
    if (next != 0) _previous = next;
    if (redraw) _send();
    return true;
  }

  void _close(int player) {
    if (_player != player) return;
    _player = _texture = null;
    _tracks = const [];
    _number = 0;
    _failedToShow = false;
  }

  void _end() => unawaited(_failures?.cancel());

  bool canChoose(SubtitleTrack t) => _texture != null && t.playable;

  void toggle() {
    if (_number != 0) return choose(0);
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
    if (track != 0) _previous = track;
    _manual = _number = track;
    // Off dismisses a failed drawing, but an unavailable layer still
    // needs its explanation beside the disabled tracks.
    if (_texture != null) {
      _failedToShow = false;
      _send();
    }
    if (SubtitleChoices.remember(_sound, selected) case final changes?) {
      _save?.call(changes);
    }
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
    if (player == null) return;
    final (width, height, lift) = _last ?? (0, 0, 0);
    final serial = ++_serial;
    unawaited(
      _device!
          .subtitle(
            player,
            track: _number,
            width: width,
            height: height,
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
