import 'dart:async';
import 'dart:ui' show PointerDeviceKind;

import 'package:flutter/gestures.dart' show kPrimaryButton;
import 'package:flutter/material.dart' hide Row;
import 'package:flutter/material.dart' as m show Row;
import 'package:flutter/services.dart';

import '../core/outside.dart' show isolated, labelControls;
import '../core/player_device.dart';
import '../core/protocol.dart' show FileUseState;
import '../core/shared_folders.dart' show fileAskedFor, folderFilmGone;
import '../core/voice.dart';
import 'decoders.dart';
import 'desktop_files.dart' show chooseSubtitles;
import 'film.dart';
import 'hint.dart';
import 'media_controls.dart';
import 'model.dart'
    show FilmRooms, FocusItem, ShowPage, filmPane, filmSignWords;
import 'message_file.dart' show FileName, fileUseText;
import 'pane.dart' show Glyph, iconButtonSize, iconScale, lineScale;
import 'player.dart' show tracksApart;
import 'player_channel.dart' show LocalSound;
import 'store.dart';
import 'subtitle_choices.dart';
import 'theme.dart';
import 'voice.dart' show MicButtons;
import 'watch.dart' show rateLabel, time;

/// How far an arrow key jumps, and how far J and L.
const filmStepMs = 5000;
const filmLeapMs = 10000;

/// How long the bar stays over the picture without a movement.
const filmRest = Duration(seconds: 3);

/// A place in a film as one says it.
String spokenTime(int ms) {
  final seconds = ms ~/ 1000;
  String part(int n, String unit) => '$n $unit${n == 1 ? '' : 's'}';
  return [
    if (seconds >= 3600) part(seconds ~/ 3600, 'hour'),
    if (seconds >= 60) part(seconds ~/ 60 % 60, 'minute'),
    part(seconds % 60, 'second'),
  ].join(' ');
}

String filmProblem(String kind, [String? format]) => switch (kind) {
  'unsupported' =>
    'This computer cannot play this kind of video${_of(format)}.',
  'sound' => 'This computer cannot play the sound of this video${_of(format)}.',
  'decoder' => 'This computer lacks a decoder for this video${_of(format)}.',
  'package' =>
    'This copy of Lalia is incomplete and cannot play this '
        'video${_of(format)}. Download Lalia again.',
  'unreadable' => 'This video cannot be read.',
  PlayerFailure.stopped => 'You stopped the download.',
  PlayerFailure.gone => 'This video is no longer in the chat.',
  'apart' => tracksApart,
  'playback' => 'This video cannot be played. It may be damaged.',
  PlayerFailure.absent => 'Lalia cannot play videos on this computer yet.',
  _ => 'This video cannot be played ($kind).',
};

String _of(String? format) => format == null ? '' : ': $format';

/// The picture plays all the same.
String refusedSound([String? format]) =>
    'This film’s sound${format == null ? '' : ' ($format)'} '
    'cannot be played here.';

String _cleanLabel(String? s) => String.fromCharCodes(
  (s ?? '').replaceAll(labelControls, '\uFFFD').trim().runes.take(80),
);

String _trackName(
  int number,
  String? nameOf,
  String? languageOf,
  String? titleOf,
) {
  final name = _cleanLabel(nameOf), code = _cleanLabel(languageOf);
  final title = _cleanLabel(titleOf);
  final language = name.isEmpty ? code : name;
  return [
    if (name.isNotEmpty) name else if (code.isNotEmpty) isolated(code),
    if (title.isNotEmpty && title.toLowerCase() != language.toLowerCase())
      isolated(title),
    if (language.isEmpty && title.isEmpty) 'Track $number',
  ].join(' · ');
}

String _subtitleLabel(SubtitleTrack t) => [
  if (t.file == null || t.language != null || t.title != null)
    _trackName(t.number, t.name, t.language, t.title),
  if (t.file case final file?) 'from ${isolated(_cleanLabel(file))}',
  if (t.forced) 'foreign parts only',
  if (t.hearing) 'hard of hearing',
  if (t.commentary) 'commentary',
  if (t.large)
    'too large'
  else if (!t.playable)
    'this computer cannot show this kind',
].join(' · ');

String _trackLabel(SoundTrack track, bool playable) {
  final label = [
    _trackName(track.number, track.name, track.language, track.title),
    if (track.channels case final int count when count > 0)
      switch (count) {
        6 => '5.1',
        8 => '7.1',
        _ => '$count.0',
      },
  ].join(' · ');
  if (playable) return label;
  return '$label (this computer cannot play ${track.format ?? 'this track'})';
}

String tooMuchText(int speed) =>
    'This computer is too slow for ${rateLabel(speed)}';

const _standsForAll = 'Paused for everyone';

/// In [small] there is no picture, only what steers the film.
enum FilmPlace { pane, fullscreen, small }

/// The film that I watch, alone or in its room.
class FilmView extends StatefulWidget {
  const FilmView(
    this.store,
    this.film, {
    super.key,
    this.place = FilmPlace.pane,
    this.keyboard,
  });

  final Store store;
  final MyFilm film;
  final FilmPlace place;

  /// The picture's, if the pane has one for it.
  final FocusNode? keyboard;

  bool get fullscreen => place == FilmPlace.fullscreen;

  @override
  State<FilmView> createState() => _FilmViewState();
}

class _FilmViewState extends State<FilmView> {
  final _own = FocusNode(debugLabel: 'film-picture');
  FocusNode get _picture => widget.keyboard ?? _own;
  final _bar = FocusNode(
    debugLabel: 'film-bar',
    canRequestFocus: false,
    skipTraversal: true,
  );

  /// In full screen the bar and the mouse pointer go away while nothing
  /// happens.
  bool _awake = true;
  Timer? _rest;

  /// The words, which stand over the buttons, or all of the bar.
  final _top = GlobalKey();
  bool _overBar = false;
  bool _overMic = false, _micFocused = false;
  FilmPhase? _last;

  /// Where the finger holds the slider. The film moves when it lets go.
  double? _dragged;

  /// Where the mouse is over the slider.
  double? _pointed;

  MyFilm get film => widget.film;
  RoomFilm? get room => switch (film) {
    final RoomFilm room => room,
    _ => null,
  };

  @override
  void initState() {
    super.initState();
    _bar.addListener(_stir);
    film.addListener(_onFilm);
  }

  @override
  void didUpdateWidget(FilmView old) {
    super.didUpdateWidget(old);
    old.film.removeListener(_onFilm);
    film.addListener(_onFilm);
  }

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    // A menu or a dialog over it opened or closed.
    ModalRoute.isCurrentOf(context);
    _wake();
  }

  @override
  void dispose() {
    _rest?.cancel();
    film.removeListener(_onFilm);
    _own.dispose();
    _bar.dispose();
    super.dispose();
  }

  void _onFilm() {
    if (film.phase != _last) _stir();
    _last = film.phase;
  }

  void _stir() => setState(_wake);

  void _wake() {
    _awake = true;
    _rest?.cancel();
    if (!widget.fullscreen) return;
    _rest = Timer(filmRest, () {
      final busy =
          film.phase != FilmPhase.playing ||
          _overBar ||
          _overMic ||
          _micFocused ||
          _dragged != null ||
          _bar.hasFocus ||
          ModalRoute.isCurrentOf(context) != true;
      if (!busy) setState(() => _awake = false);
    });
  }

  /// By a click or a key that can happen by accident, so it moves only me.
  void _playOrPause() {
    final room = this.room;
    if (room == null) return film.plays ? film.pause() : film.play();
    if (room.pauseOrReturn()) return;
    final words = room.atEnd ? 'The end' : _standsForAll;
    room.say(_picture.hasPrimaryFocus ? '$words. Shift+Space plays' : words);
  }

  void _by(int ms) => switch (film) {
    final RoomFilm room => room.jumpBy(ms),
    _ => film.jump(film.positionMs + ms),
  };

  /// ← to hear a line again is a habit, so it moves the others only with
  /// Shift.
  VoidCallback _byKey(int ms, String key) {
    final room = this.room;
    return room == null || HardwareKeyboard.instance.isShiftPressed
        ? () => _by(ms)
        : () => room.say('Shift+$key moves it for everyone');
  }

  void _toggleFullscreen() {
    if (widget.fullscreen) return exitFullscreen(context);
    if (film.surface == null) return;
    final MyFilm shown = film;
    showFullscreen(
      context,
      ListenableBuilder(
        listenable: shown,
        builder: (context, _) => shown.surface == null
            ? endFullscreen(context)
            : FilmView(widget.store, shown, place: FilmPlace.fullscreen),
      ),
    );
  }

  static final _volumeKeys = {
    LogicalKeyboardKey.arrowUp,
    LogicalKeyboardKey.arrowDown,
  };
  static final _arrows = {
    LogicalKeyboardKey.arrowLeft,
    LogicalKeyboardKey.arrowRight,
    ..._volumeKeys,
  };

  VoidCallback? _keyAction(KeyEvent event) {
    final room = this.room;
    final sound = switch (widget.store.player) {
      final LocalSound sound => sound,
      _ => null,
    };
    // By the character: these lie elsewhere on each keyboard.
    switch (event.character) {
      case '<' || '>' when room != null:
        return null;
      case '<':
        return film.slower;
      case '>':
        return film.faster;
    }
    // On a button Space presses it, and the arrows lead to the next one.
    if (_picture.hasPrimaryFocus) {
      switch (event.logicalKey) {
        case LogicalKeyboardKey.space
            when room != null && HardwareKeyboard.instance.isShiftPressed:
          return room.pauseOrPlayForAll;
        case LogicalKeyboardKey.space:
          return _playOrPause;
        case LogicalKeyboardKey.arrowLeft:
          return _byKey(-filmStepMs, '←');
        case LogicalKeyboardKey.arrowRight:
          return _byKey(filmStepMs, '→');
        case LogicalKeyboardKey.arrowUp:
          return () => sound?.louder(volumeStep);
        case LogicalKeyboardKey.arrowDown:
          return () => sound?.louder(-volumeStep);
      }
    }
    return switch (event.logicalKey) {
      LogicalKeyboardKey.keyC when !HardwareKeyboard.instance.isShiftPressed =>
        film.subtitles.toggle,
      LogicalKeyboardKey.keyF => _toggleFullscreen,
      LogicalKeyboardKey.keyJ => _byKey(-filmLeapMs, 'J'),
      LogicalKeyboardKey.keyL => _byKey(filmLeapMs, 'L'),
      LogicalKeyboardKey.keyM => () => sound?.mute(),
      LogicalKeyboardKey.home when room == null => () => film.jump(0),
      LogicalKeyboardKey.end when room == null && film.surface != null =>
        () => film.jump(film.surface!.durationMs),
      _ => null,
    };
  }

  KeyEventResult _onKey(FocusNode _, KeyEvent event) {
    final keys = HardwareKeyboard.instance;
    if (event is KeyUpEvent ||
        keys.isAltPressed ||
        keys.isControlPressed ||
        keys.isMetaPressed) {
      return KeyEventResult.ignored;
    }
    final hidden = !_awake;
    _stir();
    // The first Tab only shows what it would lead to.
    if (hidden && event.logicalKey == LogicalKeyboardKey.tab) {
      return KeyEventResult.handled;
    }
    final action = _keyAction(event);
    if (action == null) return KeyEventResult.ignored;
    // Of the held keys only the arrows go on, and none that moves others.
    final goesOn = room == null ? _arrows : _volumeKeys;
    if (event is KeyDownEvent || goesOn.contains(event.logicalKey)) action();
    return KeyEventResult.handled;
  }

  void _onPicture(TapUpDetails tap) {
    if (widget.fullscreen) _picture.requestFocus();
    if (tap.kind != PointerDeviceKind.touch) return _playOrPause();
    if (!widget.fullscreen) return;
    _overBar = false;
    if (!_awake) return _stir();
    _rest?.cancel();
    setState(() => _awake = false);
  }

  /// Why the file is not here yet, as its row in the chat says it. The app
  /// knows that only while it shows this chat.
  String get _waiting => switch (widget.store.filmFile) {
    final use? => fileUseText(use) ?? 'Waiting for the file',
    null when widget.store.filmIsAskedFor => fileAskedFor,
    null => 'Waiting for the file',
  };

  /// How much is ahead, or why nothing comes.
  String get _loading => switch (widget.store.filmFile?.state) {
    null ||
    FileUseState.fetching ||
    FileUseState.waiting => 'Loading, ${film.aheadMs ~/ 1000} s ahead',
    final state when state.isHere => 'Loading, ${film.aheadMs ~/ 1000} s ahead',
    _ => _waiting,
  };

  String get _status => switch (film.phase) {
    FilmPhase.noFile => _waiting,
    FilmPhase.opening when film.reads => _waiting,
    FilmPhase.opening => 'Opening',
    _ when film.starved => _loading,
    FilmPhase.moving when film.waits => 'Loading',
    FilmPhase.moving => 'Moving',
    FilmPhase.standing => 'Paused',
    FilmPhase.playing => 'Playing',
    FilmPhase.end => 'The end',
    _ when film.problem == PlayerFailure.gone && widget.store.filmIsInFolder =>
      folderFilmGone,
    FilmPhase.cannotPlay ||
    FilmPhase.closed => filmProblem(film.problem ?? '', film.format),
  };

  Widget _presses(Widget child) => Listener(
    // Take the keys at once. By the time a double click is ruled out the
    // person may already have clicked back into the chat.
    onPointerDown: (event) {
      if (!widget.fullscreen &&
          event.kind != PointerDeviceKind.touch &&
          event.buttons == kPrimaryButton) {
        widget.store.dispatch(const FocusItem(filmPane));
        _picture.requestFocus();
      }
    },
    child: GestureDetector(
      behavior: HitTestBehavior.opaque,
      excludeFromSemantics: true,
      onDoubleTap: _toggleFullscreen,
      onTapUp: _onPicture,
      child: child,
    ),
  );

  Widget _surface(PlayerSurface? surface) => Semantics(
    identifier: 'film-picture',
    container: true,
    focusable: true,
    focused: _picture.hasFocus,
    label: '${film.name}, $_status',
    excludeSemantics: true,
    child: Focus(
      focusNode: _picture,
      autofocus: widget.fullscreen,
      child: _presses(
        ListenableBuilder(
          listenable: _picture,
          builder: (context, child) => DecoratedBox(
            position: DecorationPosition.foreground,
            decoration: BoxDecoration(
              border: widget.fullscreen
                  ? null
                  : Border.all(
                      width: 2,
                      color: _picture.hasFocus
                          ? Look.standard.accent
                          : Colors.black,
                    ),
            ),
            child: child,
          ),
          child: ColoredBox(
            color: Colors.black,
            child: Center(
              // In a high pane the buttons stand right below the picture.
              heightFactor: surface == null || widget.fullscreen ? null : 1,
              child: surface == null
                  ? null
                  : AspectRatio(
                      key: const ValueKey('film-frame'),
                      aspectRatio: surface.width / surface.height,
                      child: !film.hasPicture || (room?.joining ?? false)
                          ? null
                          : Stack(
                              fit: StackFit.expand,
                              children: [
                                Texture(textureId: surface.texture),
                                if (film.subtitles.texture case final texture?)
                                  _SubtitlePicture(
                                    film.subtitles,
                                    texture,
                                    widget.fullscreen ? _top : null,
                                  ),
                              ],
                            ),
                    ),
            ),
          ),
        ),
      ),
    ),
  );

  Widget _slider(int duration) {
    final at = (_dragged ?? film.positionMs.toDouble()).clamp(
      0.0,
      duration.toDouble(),
    );
    String said(double ms) =>
        '${spokenTime(ms.round())} of ${spokenTime(duration)}';
    final moves = room?.canMove ?? true;
    // The slider's own steps are a part of the film, which is far too much.
    return Semantics(
      identifier: 'film-position',
      container: true,
      slider: true,
      label: 'Place in the video',
      value: said(at),
      increasedValue: said(at + filmStepMs),
      decreasedValue: said(at - filmStepMs),
      onIncrease: moves ? () => _by(filmStepMs) : null,
      onDecrease: moves ? () => _by(-filmStepMs) : null,
      excludeSemantics: true,
      child: LayoutBuilder(
        builder: (context, box) {
          const margin = 12.0, label = 80.0;
          final track = box.maxWidth - 2 * margin;
          return MouseRegion(
            onHover: (mouse) =>
                setState(() => _pointed = mouse.localPosition.dx),
            onExit: (_) => setState(() => _pointed = null),
            child: Stack(
              clipBehavior: Clip.none,
              children: [
                // The picture has the arrow keys.
                ExcludeFocus(
                  child: Slider(
                    padding: const EdgeInsets.symmetric(horizontal: margin),
                    max: duration.toDouble(),
                    value: at,
                    // A lighter line, as far as the film is here.
                    secondaryTrackValue: film.loadedMs?.toDouble().clamp(
                      at,
                      duration.toDouble(),
                    ),
                    onChangeStart: (ms) => setState(() => _dragged = ms),
                    onChanged: moves
                        ? (ms) => setState(() => _dragged = ms)
                        : null,
                    onChangeEnd: (ms) {
                      _dragged = null;
                      film.jump(ms.round());
                      _stir();
                    },
                  ),
                ),
                if (_pointed case final x?)
                  Positioned(
                    top: 0,
                    left: (x - label / 2).clamp(0, box.maxWidth - label),
                    width: label,
                    child: IgnorePointer(
                      child: FractionalTranslation(
                        translation: const Offset(0, -1),
                        child: ColoredBox(
                          color: Colors.black87,
                          child: Text(
                            time(
                              (duration * ((x - margin) / track).clamp(0, 1))
                                  .round(),
                            ),
                            key: const ValueKey('film-pointed'),
                            textAlign: TextAlign.center,
                            style: Lalia.time.copyWith(
                              color: Look.standard.text,
                            ),
                          ),
                        ),
                      ),
                    ),
                  ),
              ],
            ),
          );
        },
      ),
    );
  }

  Widget _play(
    String id,
    String words,
    VoidCallback? press, {
    required bool pauses,
    IconData? who,
    bool marked = false,
  }) => Semantics(
    identifier: id,
    container: true,
    child: Hint.button(
      words,
      m.Row(
        mainAxisSize: MainAxisSize.min,
        spacing: 2,
        children: [
          Glyph(pauses ? Icons.pause : Icons.play_arrow, size: 24),
          if (who != null) Glyph(who, size: 20),
        ],
      ),
      press,
      constraints: who == null
          ? iconButtonSize(context, 36)
          : BoxConstraints.tight(const Size(64, 40) * iconScale(context)),
      padding: EdgeInsets.zero,
      color: marked ? Look.of(context).accent : null,
      // The two signs of one button belong together.
      style: who == null
          ? null
          : IconButton.styleFrom(
              backgroundColor: Look.of(context).panelRaised,
              shape: RoundedRectangleBorder(
                side: BorderSide(color: Look.of(context).line),
                borderRadius: BorderRadius.all(Radius.circular(Lalia.radius)),
              ),
            ),
    ),
  );

  /// The two pauses. No button moves when another one is hidden.
  Widget _pauses(RoomFilm room) => m.Row(
    mainAxisSize: MainAxisSize.min,
    spacing: 10,
    children: [
      Visibility(
        visible: room.canPause || room.pausedForMe,
        maintainSize: true,
        maintainAnimation: true,
        maintainState: true,
        child: room.pausedForMe
            ? _play(
                'film-mine',
                'Back to the others',
                room.play,
                pauses: false,
                who: Icons.person,
              )
            : _play(
                'film-mine',
                'Pause for me',
                room.pause,
                pauses: true,
                who: Icons.person,
              ),
      ),
      _play(
        'film-all',
        room.runs ? 'Pause for everyone' : 'Play for everyone',
        room.canPress ? room.pauseOrPlayForAll : null,
        pauses: room.runs,
        who: Icons.public,
        marked: room.said?.startsWith(_standsForAll) ?? false,
      ),
    ],
  );

  /// What the room has to say.
  List<Widget> _roomWords(RoomFilm room, Look look) {
    Widget words(String id, String text, [Color? color]) => Semantics(
      identifier: id,
      container: true,
      liveRegion: true,
      child: Text(text, style: TextStyle(color: color ?? look.soft)),
    );
    final apart = room.roomMs - room.positionMs;
    return [
      if (room.joining) words('film-joining', 'Joining the film'),
      // Why the buttons are off. Nobody knows then where the others are, so
      // this stands in place of that, and a small window has room for it.
      if (room.wait == FilmWaitsDto.clock && !room.joining)
        words('film-behind', 'Somebody changed the playback. Catching up.')
      else if (room.wait == FilmWaitsDto.newer)
        words(
          'film-newer',
          'Somebody here has a newer Lalia. Update yours to follow them.',
          look.warning,
        )
      else if (room.pausedForMe)
        // It changes all the time, so it is not spoken.
        Text(
          apart == 0
              ? 'Paused for you'
              : 'Paused for you. The others are ${time(apart.abs())} '
                    '${apart > 0 ? 'ahead' : 'behind'}',
          style: TextStyle(color: look.warning),
        ),
      if (room.catchingUp && !room.waits && room.wait != FilmWaitsDto.clock)
        words('film-catching', 'Catching up…'),
      if (room.said case final said?) words('film-said', said),
    ];
  }

  /// It stands apart from the words, which take clicks for the picture: there a
  /// single click has to wait until it can be no double click any more.
  List<Widget> _wayOut() => [
    if (room?.pausedForMe ?? false)
      Semantics(
        identifier: 'film-alone',
        container: true,
        child: TextButton(
          onPressed: widget.store.continueAlone,
          child: const Text('Continue on my own'),
        ),
      ),
  ];

  /// What there is to say while the picture is there.
  List<Widget> _words(PlayerSurface surface) {
    const look = Look.standard;
    final room = this.room;
    return [
      if (room != null) ..._roomWords(room, look),
      if (film.waits ||
          film.phase == FilmPhase.standing &&
              !film.plays &&
              // Else that stands there already.
              !(room?.pausedForMe ?? false) &&
              room?.said == null ||
          film.phase == FilmPhase.end)
        Text(_status, style: TextStyle(color: look.soft)),
      if (film.tooMuch case final speed?)
        Text(
          room == null
              ? tooMuchText(speed)
              : speed == 1000
              ? 'This computer can’t keep up with the film.'
              : 'This computer cannot follow at ${rateLabel(speed)}',
          style: TextStyle(color: look.soft),
        ),
      if (surface.audio == 'silent')
        Text('No sound on this device', style: TextStyle(color: look.soft)),
      if (film.soundProblem case final reason?)
        Text(reason, style: TextStyle(color: look.soft)),
      if (film.subtitles.manualFailure)
        Text(film.subtitles.failure, style: TextStyle(color: look.soft)),
      if (surface.sound == null && surface.tracks.isNotEmpty)
        Text(
          refusedSound(surface.tracks.first.format),
          style: TextStyle(color: look.soft),
        ),
    ];
  }

  static String _timeOf(int at, int all) => '${time(at)} / ${time(all)}';

  List<Widget> _plays() => [
    if (room case final room?)
      _pauses(room)
    else
      _play(
        'film-play',
        film.plays ? 'Pause' : 'Play',
        _playOrPause,
        pauses: film.plays,
      ),
  ];

  Widget _time(PlayerSurface surface) => SteadyText(
    _timeOf(_dragged?.round() ?? film.positionMs, surface.durationMs),
    all: [_timeOf(surface.durationMs, surface.durationMs)],
    style: Lalia.time.copyWith(color: Look.of(context).text),
  );

  /// My own film, in whose room I can watch it with others.
  PostedFilm? get _posted =>
      widget.place == FilmPlace.pane ? widget.store.ownFilmRoom : null;

  /// Whether the way there has room beside the other buttons.
  bool _wayFits(double width) => width >= 480 * lineScale(context);

  /// Whether the buttons fit on one line with the longer of its two labels.
  bool _onOneLine(PlayerSurface surface, double width) {
    final label = Theme.of(context).textTheme.labelLarge!;
    final length = _timeOf(surface.durationMs, surface.durationMs);
    final scale = lineScale(context);
    final sound = width >= 600 * scale && _hasMenu;
    final icons = (width >= 740 * scale ? 470 : 210) + (sound ? 48 : 0);
    return width >=
        icons * lineScale(context) +
            textWidth(context, length, Lalia.time) +
            textWidth(context, 'Watch together', label);
  }

  bool get _hasSubtitles =>
      film.subtitles.tracks.isNotEmpty ||
      film.subtitles.failed ||
      film.subtitles.canOpen;
  bool get _hasMenu => (film.surface?.tracks.length ?? 0) > 1 || _hasSubtitles;
  String get _menuName => _hasSubtitles ? 'Sound and subtitles' : 'Sound';

  void _soundMenu(BuildContext anchor) {
    final current = film, surface = current.surface;
    if (surface == null || !_hasMenu) return;
    final tracks = surface.tracks;
    final words = current.subtitles;
    final offered = words.tracks;
    final failed = words.layerFailed;
    bool valid() =>
        identical(current.surface, surface) &&
        identical(words.tracks, offered) &&
        words.layerFailed == failed;
    PopupMenuItem<void> item(
      String id,
      String label,
      bool Function() selected,
      VoidCallback? choose, {
      int? file,
    }) => PopupMenuItem<void>(
      enabled: choose != null,
      onTap: () {
        if (valid()) choose?.call();
      },
      child: ListenableBuilder(
        listenable: current,
        builder: (context, _) {
          if (!valid()) return endFullscreen(context);
          final checked = selected();
          final reason = file == null ? null : words.reason(file);
          final shown = reason == null ? label : '$reason · $label';
          return Semantics(
            container: true,
            identifier: id,
            label: shown,
            excludeSemantics: true,
            checked: checked,
            child: m.Row(
              children: [
                SizedBox(
                  width: 24,
                  child: checked ? const Glyph(Icons.check, size: 16) : null,
                ),
                Expanded(
                  child: Text(
                    shown,
                    style: reason != null && words.failed
                        ? TextStyle(color: Look.of(context).soft)
                        : null,
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                  ),
                ),
              ],
            ),
          );
        },
      ),
    );
    // A waiting file can arrive while the menu is open. Changing size
    // or timing should leave the menu and its scroll position alone.
    PopupMenuItem<void> controls(
      String label,
      List<Widget> Function() buttons,
    ) => PopupMenuItem<void>(
      enabled: false,
      height: 0,
      child: ListenableBuilder(
        listenable: current,
        builder: (context, _) => words.number == 0
            ? const SizedBox.shrink()
            : Wrap(
                crossAxisAlignment: WrapCrossAlignment.center,
                children: [Text(label), ...buttons()],
              ),
      ),
    );
    Widget timing(int step, String text) => Semantics(
      container: true,
      identifier: 'film-subtitle-timing-$step',
      child: TextButton(
        style: TextButton.styleFrom(
          minimumSize: const Size(40, 40),
          padding: const EdgeInsets.symmetric(horizontal: 4),
        ),
        onPressed: () {
          if (valid()) words.setTiming(step == 0 ? 0 : words.timing + step);
        },
        child: Text(
          text,
          semanticsLabel: step == 0
              ? '$text, reset subtitle timing'
              : '$text ${step < 0 ? 'earlier' : 'later'}',
        ),
      ),
    );
    final box = anchor.findRenderObject()! as RenderBox;
    final overlay = Overlay.of(anchor).context.findRenderObject()! as RenderBox;
    final edge = box.localToGlobal(Offset.zero, ancestor: overlay);
    unawaited(
      showMenu<void>(
        context: anchor,
        constraints: const BoxConstraints(maxWidth: 320),
        position: RelativeRect.fromRect(
          edge & box.size,
          Offset.zero & overlay.size,
        ),
        items: [
          if (tracks.length > 1) ...[
            const PopupMenuItem<void>(enabled: false, child: Text('Sound')),
            for (final t in tracks)
              item(
                'film-sound-${t.number}',
                _trackLabel(t, current.canChoose(t)),
                () => current.surface?.sound == t.number,
                current.canChoose(t)
                    ? () => current.chooseSound(t.number)
                    : null,
              ),
          ],
          if (_hasSubtitles) ...[
            const PopupMenuItem<void>(enabled: false, child: Text('Subtitles')),
            if (failed)
              PopupMenuItem<void>(enabled: false, child: Text(words.failure)),
            item(
              'film-subtitle-0',
              'Off',
              () => words.number == 0,
              () => words.choose(0),
            ),
            for (final t in offered)
              item(
                'film-subtitle-${t.number}',
                _subtitleLabel(t),
                () => words.number == t.number,
                words.canChoose(t) ? () => words.choose(t.number) : null,
                file: t.file == null ? null : t.number,
              ),
            if (words.canOpen)
              item(
                'film-subtitle-file',
                'From a file…',
                () => false,
                () => unawaited(words.fromFile(_pickSubtitle)),
              ),
            if (words.number != 0 || words.canOpen) ...[
              controls(
                'Size',
                () => [
                  for (final size in subtitleSizes)
                    Semantics(
                      container: true,
                      identifier: 'film-subtitle-size-$size',
                      selected: words.size == size,
                      child: TextButton(
                        style: TextButton.styleFrom(
                          minimumSize: const Size(56, 40),
                          padding: const EdgeInsets.symmetric(horizontal: 4),
                        ),
                        onPressed: () {
                          if (valid()) words.resize(size);
                        },
                        child: Text(
                          '$size%',
                          style: TextStyle(
                            decoration: words.size == size
                                ? TextDecoration.underline
                                : null,
                          ),
                        ),
                      ),
                    ),
                ],
              ),
              controls('Timing', () {
                final at = words.timing;
                final sign = at < 0
                    ? '−'
                    : at > 0
                    ? '+'
                    : '';
                final seconds = (at.abs() / 10).toStringAsFixed(1);
                return [
                  timing(-10, '−1 s'),
                  timing(-1, '−0.1 s'),
                  timing(0, '$sign$seconds s'),
                  timing(1, '+0.1 s'),
                  timing(10, '+1 s'),
                ];
              }),
            ],
          ],
        ],
      ),
    );
  }

  Future<List<String>?> _pickSubtitle() async {
    final store = widget.store, current = film;
    try {
      return await chooseSubtitles(context, store);
    } on Object {
      if (mounted && store.film == current) {
        ScaffoldMessenger.of(context).showSnackBar(
          const SnackBar(content: Text('The file dialog could not be opened.')),
        );
      }
      return null;
    }
  }

  /// Where [width] is too small, the speed and the volume are in a menu, and
  /// at last the way from my own film to the others too. With a [slider] in
  /// the same line there is less room.
  List<Widget> _others(double width, {bool slider = false}) {
    final look = Look.of(context);
    final store = widget.store, s = store.state;
    final scale = lineScale(context);
    final of = _posted;
    final roomy = width >= (of == null ? 600 : 740) * scale;
    final separateSound = width >= 600 * scale;
    final sounds = _hasMenu;
    final enter = widget.fullscreen ? null : _toggleFullscreen;
    final inMenu = of != null && (slider ? !roomy : !_wayFits(width));
    final costs = of == null
        ? ''
        : [?s.watchWords(of), s.joinFilmWords].join('. ');
    return [
      if (of != null && !inMenu) ...[
        if (s.watchWords(of) case final who? when !slider)
          Flexible(
            child: Padding(
              padding: const EdgeInsets.only(right: 4),
              child: Text(
                who,
                maxLines: 1,
                overflow: TextOverflow.ellipsis,
                style: TextStyle(fontSize: 13, color: look.soft),
              ),
            ),
          ),
        Semantics(
          identifier: 'film-together',
          container: true,
          child: Hint(
            costs,
            child: TextButton(
              onPressed: () => store.watchPosted(of),
              child: Text(s.joinFilmLabel(of)),
            ),
          ),
        ),
      ],
      Semantics(
        identifier: 'film-speed',
        container: true,
        child: SpeedButton(
          speeds: filmSpeeds,
          speed: film.speed,
          choose: film.setSpeed,
          enabled: room?.canMove ?? true,
          volume: roomy ? null : VolumeControl(store.player, slider: true),
          menuHint: sounds && !separateSound && !inMenu
              ? _hasSubtitles
                    ? 'Speed, volume, sound and subtitles'
                    : 'Speed, volume and sound'
              : null,
          more: [
            if (sounds && !separateSound)
              PopupMenuItem<void>(
                onTap: () => _soundMenu(context),
                child: Semantics(
                  identifier: 'film-sound',
                  container: true,
                  child: Text('$_menuName…'),
                ),
              ),
            if (inMenu)
              PopupMenuItem<void>(
                height: 64,
                onTap: () => store.watchPosted(of),
                child: Column(
                  mainAxisSize: MainAxisSize.min,
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    Text(s.joinFilmLabel(of)),
                    Text(
                      costs,
                      style: TextStyle(fontSize: 12, color: look.soft),
                    ),
                  ],
                ),
              ),
          ],
        ),
      ),
      if (sounds && separateSound)
        Builder(
          builder: (anchor) => Semantics(
            identifier: 'film-sound',
            container: true,
            child: Hint.button(
              _menuName,
              Glyph(
                _hasSubtitles ? Icons.subtitles : Icons.audiotrack,
                size: 20,
              ),
              () => _soundMenu(anchor),
            ),
          ),
        ),
      // The window has them in the bar of voice.
      if (widget.fullscreen) MicButtons(store),
      if (roomy)
        Flexible(
          // Beside the names only they get shorter.
          flex: of == null || slider ? 1 : 0,
          child: ConstrainedBox(
            constraints: const BoxConstraints(maxWidth: 216),
            child: MediaControls(device: store.player, enterFullscreen: enter),
          ),
        )
      else
        FullscreenButton(enter),
    ];
  }

  Widget _buttons(PlayerSurface surface, double width) {
    final plays = Wrap(
      spacing: 10,
      crossAxisAlignment: WrapCrossAlignment.center,
      children: [..._plays(), _time(surface)],
    );
    final others = widget.fullscreen && width < 600 * lineScale(context)
        ? Wrap(
            alignment: WrapAlignment.end,
            crossAxisAlignment: WrapCrossAlignment.center,
            children: _others(width),
          )
        : m.Row(
            mainAxisSize: MainAxisSize.min,
            mainAxisAlignment: MainAxisAlignment.end,
            children: _others(width),
          );
    // Whoever comes, it stays one line or two: another one would take room from
    // the picture. Only the names get shorter.
    if (_posted != null && _wayFits(width)) {
      return _onOneLine(surface, width)
          ? m.Row(
              mainAxisAlignment: MainAxisAlignment.spaceBetween,
              spacing: 12,
              children: [
                plays,
                Flexible(child: others),
              ],
            )
          : Column(
              crossAxisAlignment: CrossAxisAlignment.stretch,
              children: [
                plays,
                Align(alignment: Alignment.centerRight, child: others),
              ],
            );
    }
    return Wrap(
      alignment: WrapAlignment.spaceBetween,
      spacing: 12,
      crossAxisAlignment: WrapCrossAlignment.center,
      children: [plays, others],
    );
  }

  /// What to install, as text to copy.
  Widget _decoderHelp() => Semantics(
    identifier: 'film-decoder',
    container: true,
    child: SelectableText.rich(
      TextSpan(
        children: [
          for (final (n, step) in decoderHelpHere().indexed) ...[
            TextSpan(text: '${n == 0 ? '' : '\n'}${step.say}'),
            if (step.command case final command?)
              TextSpan(text: '\n$command', style: Lalia.time),
          ],
        ],
      ),
      style: TextStyle(color: Look.of(context).text),
    ),
  );

  Widget _withoutPicture() => Padding(
    padding: const EdgeInsets.all(12),
    child: Wrap(
      spacing: 12,
      crossAxisAlignment: WrapCrossAlignment.center,
      children: [
        Semantics(
          identifier: 'film-status',
          container: true,
          liveRegion: true,
          child: Text(
            _status,
            style: TextStyle(
              color: film.phase == FilmPhase.cannotPlay
                  ? Look.of(context).warning
                  : Look.of(context).soft,
            ),
          ),
        ),
        if (film.phase == FilmPhase.cannotPlay &&
            film.problem != PlayerFailure.gone)
          Semantics(
            identifier: 'film-again',
            container: true,
            child: OutlinedButton(
              onPressed: film.tryAgain,
              child: const Text('Try again'),
            ),
          ),
        if (film.problem == 'decoder') _decoderHelp(),
        if (room case final room?) ...[
          _pauses(room),
          Text(
            time(room.roomMs),
            style: Lalia.time.copyWith(color: Look.of(context).text),
          ),
          ..._roomWords(room, Look.of(context)),
          ..._wayOut(),
        ],
      ],
    ),
  );

  /// Who is in the room, and what they say of their player.
  Widget _people() {
    final there = widget.store.state.voice?.together ?? const [];
    return Semantics(
      identifier: 'film-people',
      container: true,
      child: Padding(
        padding: const EdgeInsets.fromLTRB(12, 4, 12, 0),
        // One line, whoever comes: another would take room from the picture.
        child: SingleChildScrollView(
          scrollDirection: Axis.horizontal,
          child: Text(
            there.isEmpty
                ? 'Waiting for others'
                : [
                    for (final p in there)
                      [p.name, ?filmSignWords(p)].join(': '),
                  ].join(' · '),
            softWrap: false,
            style: TextStyle(color: Look.of(context).soft, fontSize: 13),
          ),
        ),
      ),
    );
  }

  /// They lie over the lower edge of the picture, so that they never take room
  /// from it, and scroll where there is little.
  Widget _above(PlayerSurface surface) {
    final words = _words(surface), out = _wayOut();
    return SingleChildScrollView(
      child: OnPicture(
        color: Colors.black87,
        child: Wrap(
          crossAxisAlignment: WrapCrossAlignment.center,
          children: [
            // A click on them is one on the picture. This stays without words:
            // they can go before it is known that no double click follows.
            _presses(
              Padding(
                padding: EdgeInsets.symmetric(
                  horizontal: words.isEmpty ? 0 : 12,
                ),
                child: Wrap(
                  spacing: 12,
                  crossAxisAlignment: WrapCrossAlignment.center,
                  children: words,
                ),
              ),
            ),
            ...out,
          ],
        ),
      ),
    );
  }

  List<Widget> _bars(PlayerSurface surface, double width) => [
    _slider(surface.durationMs),
    Padding(
      padding: const EdgeInsets.fromLTRB(8, 4, 8, 6),
      child: _buttons(surface, width),
    ),
  ];

  /// All in one line, so that a low pane keeps a picture.
  Widget _oneBar(PlayerSurface surface, double width) => Padding(
    padding: const EdgeInsets.symmetric(horizontal: 8),
    child: m.Row(
      children: [
        ..._plays(),
        Expanded(child: _slider(surface.durationMs)),
        _time(surface),
        ..._others(width, slider: true),
      ],
    ),
  );

  /// The bar lies over the picture.
  Widget _wide(PlayerSurface? surface) => MouseRegion(
    cursor: _awake ? MouseCursor.defer : SystemMouseCursors.none,
    onHover: (_) => _stir(),
    child: Stack(
      fit: StackFit.expand,
      children: [
        _surface(surface),
        MouseRegion(
          hitTestBehavior: HitTestBehavior.deferToChild,
          onEnter: (_) => _overMic = true,
          onExit: (_) => _overMic = false,
          child: Focus(
            canRequestFocus: false,
            onFocusChange: (focused) {
              _micFocused = focused;
              if (_awake) _stir();
            },
            child: FullscreenMic(widget.store, controls: _awake),
          ),
        ),
        if (_awake && surface != null)
          Align(
            alignment: Alignment.bottomCenter,
            child: MouseRegion(
              onEnter: (_) => _overBar = true,
              onExit: (_) => _overBar = false,
              child: ColoredBox(
                color: Colors.black87,
                child: HintsAbove(
                  top: _top,
                  child: Padding(
                    key: _top,
                    padding: const EdgeInsets.all(8),
                    child: Focus(
                      focusNode: _bar,
                      child: Column(
                        mainAxisSize: MainAxisSize.min,
                        crossAxisAlignment: CrossAxisAlignment.stretch,
                        children: [
                          Flexible(child: _above(surface)),
                          ..._bars(surface, MediaQuery.sizeOf(context).width),
                        ],
                      ),
                    ),
                  ),
                ),
              ),
            ),
          ),
      ],
    ),
  );

  Widget _beside(PlayerSurface? surface) => LayoutBuilder(
    builder: (context, box) {
      final scale = lineScale(context), width = box.maxWidth;
      final low = box.maxHeight < 280 * scale && width >= 480 * scale;
      final parts = Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          if (room != null && !low) _people(),
          Expanded(
            child: LayoutBuilder(
              builder: (context, rest) {
                Widget below(Widget child) => ConstrainedBox(
                  constraints: BoxConstraints(maxHeight: rest.maxHeight),
                  child: SingleChildScrollView(child: child),
                );
                return Column(
                  crossAxisAlignment: CrossAxisAlignment.stretch,
                  children: [
                    Flexible(
                      child: Stack(
                        children: [
                          _surface(surface),
                          if (surface != null)
                            Positioned.fill(
                              child: Align(
                                alignment: Alignment.bottomLeft,
                                child: KeyedSubtree(
                                  key: _top,
                                  child: _above(surface),
                                ),
                              ),
                            ),
                        ],
                      ),
                    ),
                    if (surface == null)
                      below(_withoutPicture())
                    else
                      below(
                        HintsAbove(
                          top: _top,
                          child: Column(
                            crossAxisAlignment: CrossAxisAlignment.stretch,
                            children: low
                                ? [_oneBar(surface, width)]
                                : _bars(surface, width),
                          ),
                        ),
                      ),
                  ],
                );
              },
            ),
          ),
        ],
      );
      // A click beside a button is none on the pane: the keyboard stays.
      return GestureDetector(
        behavior: HitTestBehavior.opaque,
        excludeFromSemantics: true,
        onTap: () {},
        child: parts,
      );
    },
  );

  /// What stands below the name while nothing else tells it. It is always one
  /// line, so that no button moves.
  String get _news {
    final room = this.room;
    if (room?.said case final said?) return said;
    if (room == null || film.surface == null) return _status;
    if (room.pausedForMe) return 'Paused for you';
    return switch (room.wait) {
      FilmWaitsDto.clock => 'Catching up',
      FilmWaitsDto.newer => 'Somebody here has a newer Lalia',
      _ when room.catchingUp && !room.waits => 'Catching up',
      _ => _status,
    };
  }

  /// The film goes on out of sight. The name and the pauses are always there.
  Widget _small(PlayerSurface? surface) => LayoutBuilder(
    builder: (context, box) {
      final width = box.maxWidth / lineScale(context);
      return m.Row(
        children: [
          Expanded(
            flex: 2,
            child: Semantics(
              identifier: 'film-show',
              container: true,
              button: true,
              label: 'Show the video ${film.name}, $_news',
              excludeSemantics: true,
              onTap: _show,
              child: inkTarget(
                onTap: _show,
                child: Padding(
                  padding: const EdgeInsets.all(4),
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: [
                      FileName(film.name, size: 14),
                      Text(
                        _news,
                        maxLines: 1,
                        overflow: TextOverflow.ellipsis,
                        style: TextStyle(
                          fontSize: 12,
                          color: film.phase == FilmPhase.cannotPlay
                              ? Look.of(context).warning
                              : Look.of(context).soft,
                        ),
                      ),
                    ],
                  ),
                ),
              ),
            ),
          ),
          if (surface != null || room != null) ..._plays(),
          if (surface != null) ...[
            if (width >= 700)
              Expanded(flex: 3, child: _slider(surface.durationMs)),
            if (width >= 520) _time(surface),
          ],
          if (width >= 420)
            Container(
              width: width >= 900 ? 172 : null,
              // The other buttons bring their margin along, a slider does not.
              padding: width >= 900 ? const EdgeInsets.only(right: 12) : null,
              child: VolumeControl(widget.store.player, slider: width >= 900),
            ),
          if (room == null)
            Semantics(
              identifier: 'film-close',
              container: true,
              child: Hint.button(
                'Close the video',
                const Glyph(Icons.close, size: 20),
                widget.store.closeFilm,
                constraints: iconButtonSize(context, 36),
                padding: EdgeInsets.zero,
              ),
            ),
        ],
      );
    },
  );

  void _show() => widget.store.dispatch(const ShowPage(filmPane));

  @override
  Widget build(BuildContext context) => Focus(
    canRequestFocus: false,
    skipTraversal: true,
    onKeyEvent: widget.place == FilmPlace.small ? null : _onKey,
    child: ListenableBuilder(
      listenable: Listenable.merge([film, widget.store]),
      builder: (context, _) => switch (widget.place) {
        FilmPlace.pane => _beside(film.surface),
        FilmPlace.fullscreen => _wide(film.surface),
        FilmPlace.small => _small(film.surface),
      },
    ),
  );
}

/// Measure after layout, when the controls and the displayed picture
/// have their final positions. A letterbox may already clear the bar.
class _SubtitlePicture extends StatefulWidget {
  const _SubtitlePicture(this.subtitles, this.texture, this.bar);

  final FilmSubtitles subtitles;
  final int texture;
  final GlobalKey? bar;

  @override
  State<_SubtitlePicture> createState() => _SubtitlePictureState();
}

class _SubtitlePictureState extends State<_SubtitlePicture> {
  @override
  void didUpdateWidget(_SubtitlePicture old) {
    super.didUpdateWidget(old);
    if (old.subtitles != widget.subtitles) old.subtitles.hide(this);
  }

  @override
  void dispose() {
    widget.subtitles.hide(this);
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final ratio = MediaQuery.devicePixelRatioOf(context);
    return LayoutBuilder(
      builder: (context, box) {
        WidgetsBinding.instance.addPostFrameCallback((_) {
          if (!mounted) return;
          final picture = this.context.findRenderObject();
          if (picture is! RenderBox || !picture.hasSize) return;
          final controls = widget.bar?.currentContext?.findRenderObject();
          final bottom = picture.localToGlobal(
            picture.size.bottomLeft(Offset.zero),
          );
          final top = controls is RenderBox
              ? controls.localToGlobal(Offset.zero).dy
              : bottom.dy;
          widget.subtitles.layout(
            this,
            fullscreen: widget.bar != null,
            width: (picture.size.width * ratio).round(),
            height: (picture.size.height * ratio).round(),
            lift: ((bottom.dy - top) * ratio).round(),
          );
        });
        return Texture(textureId: widget.texture);
      },
    );
  }
}
