import 'dart:async';

import 'package:flutter/foundation.dart';
import 'package:flutter/services.dart';

import '../core/player_device.dart';

typedef SoundLevel = ({int level, bool muted, bool failed});

/// A player whose loudness is mine to choose. Nobody else is told.
abstract interface class LocalSound {
  /// Null while nothing with sound is open.
  ValueListenable<SoundLevel>? get sound;

  /// The level that I chose last, also while nothing is open.
  ValueListenable<SoundLevel> get chosen;

  /// For the next film. It is not muted, or it would begin silent for a
  /// reason long forgotten.
  void beginAt(int level);
  Future<void> volume(int level, {required bool muted});
}

/// The player the runner provides, over the method channel
/// `lalia/player` and the event channel `lalia/player/events`.
///
/// Both carry maps of the standard codec.  A key this side does not
/// know is ignored, and so is an event it does not know; a value of the
/// wrong type is refused.  A runner without a player answers nothing,
/// which is [PlayerFailure.absent].
class ChannelPlayerDevice
    implements PlayerDevice, FilmDevice, LocalSound, SubtitleDevice {
  ChannelPlayerDevice({BinaryMessenger? messenger, void Function(String)? log})
    : _log = log,
      _messenger = messenger,
      _methods = MethodChannel(
        'lalia/player',
        const StandardMethodCodec(),
        messenger,
      ),
      _stream = MethodChannel(
        _eventsName,
        const StandardMethodCodec(),
        messenger,
      );

  static const String _eventsName = 'lalia/player/events';
  static const MethodCodec _codec = StandardMethodCodec();

  final BinaryMessenger? _messenger;
  final MethodChannel _methods;
  final MethodChannel _stream;
  final void Function(String)? _log;

  // During a sound change either of the two players may have to resume.
  final _opening = <int>{};
  final _audible = <int>{};
  var _free = Completer<void>();
  @override
  Future<void> get nextClose => _free.future;

  void _freed() {
    _free.complete();
    _free = Completer();
  }

  final _sound = ValueNotifier((level: 100, muted: false, failed: false));
  @override
  ValueListenable<SoundLevel> get chosen => _sound;

  @override
  void beginAt(int level) =>
      _sound.value = (level: level, muted: false, failed: false);

  @override
  ValueListenable<SoundLevel>? get sound => _audible.isEmpty ? null : _sound;

  @override
  Future<void> volume(int level, {required bool muted}) async {
    if (_audible.isEmpty) return;
    final next = (level: level.clamp(0, 100), muted: muted, failed: false);
    _sound.value = next;
    await Future.wait([for (final player in _audible) _volume(player, next)]);
  }

  Future<void> _volume(int player, SoundLevel next) async {
    try {
      await _call<void>('volume', {
        'player': player,
        'level': next.level,
        'muted': next.muted,
      });
    } on PlayerFailure {
      // A late refusal must not undo a later drag or a new player.
      if (_audible.contains(player) && _sound.value == next) {
        _sound.value = (level: next.level, muted: next.muted, failed: true);
      }
    }
  }

  BinaryMessenger get _binary =>
      _messenger ?? ServicesBinding.instance.defaultBinaryMessenger;

  /// The event channel's own protocol (`listen` and `cancel`, and
  /// envelopes back), spoken here because a runner without a player
  /// must be a typed answer to `open` and not an error reported from
  /// inside the framework.
  late final StreamController<PlayerEvent> _events = StreamController.broadcast(
    onListen: () {
      _binary.setMessageHandler(_eventsName, _receive);
      unawaited(_tell('listen'));
    },
    onCancel: () {
      _binary.setMessageHandler(_eventsName, null);
      unawaited(_tell('cancel'));
    },
  );

  Future<void> _tell(String method) async {
    try {
      await _stream.invokeMethod<void>(method);
    } on MissingPluginException {
      // No player: `open` says so.
    } on PlatformException catch (e) {
      if (_events.hasListener) _events.addError(PlayerFailure(_kind(e.code)));
    }
  }

  Future<ByteData?> _receive(ByteData? message) async {
    if (message == null) {
      // The runner ended the stream.
      _events.addError(const PlayerFailure('closed'));
      return null;
    }
    try {
      final fields = _codec.decodeEnvelope(message);
      if (fields case {'event': 'subtitle_failed'}) {
        if (fields case {
          'player': final int player,
          'serial': final int serial,
        }) {
          _failures.add((player: player, serial: serial));
        }
        return null;
      }
      final event = decodeEvent(fields);
      if (_log != null && event is PlayerReport && fields is Map) {
        final ms = fields['move_ms'];
        if (event is PlayerAligned && ms is int) {
          final play = fields['play_ms'];
          _log(
            'move=${event.revision} native_ms=$ms '
            'mixed=${fields['mixed_output'] == true ? 1 : 0}'
            '${play is int ? ' play_ms=$play' : ''}',
          );
        }
        if (fields case {
          'sink_rendered': final int rendered,
          'sink_dropped': final int dropped,
          'worst_ms': final int late,
        }) {
          _log('rendered=$rendered dropped=$dropped worst_ms=$late');
        }
      }
      if (event is PlayerBroke) {
        _opening.remove(event.player);
        _audible.remove(event.player);
        _freed();
      }
      if (event != null) _events.add(event);
    } on PlatformException catch (e) {
      _events.addError(PlayerFailure(_kind(e.code)));
    } on FormatException {
      _events.addError(const PlayerFailure('unknown'));
    }
    return null;
  }

  @override
  Stream<PlayerEvent> get events => _events.stream;

  Future<T?> _call<T>(String method, Map<String, Object?> arguments) async {
    try {
      return await _methods.invokeMethod<T>(method, arguments);
    } on MissingPluginException {
      throw const PlayerFailure(PlayerFailure.absent);
    } on PlatformException catch (e) {
      throw PlayerFailure(
        _kind(e.code),
        sound: switch (e.details) {
          final int number
              when e.code == 'sound' && number >= 1 && number <= 100 =>
            number,
          _ => null,
        },
        format: switch (e.details) {
          final String name when name.isNotEmpty => name,
          _ => null,
        },
      );
    }
  }

  @override
  Future<PlayerSurface> open(
    int player,
    String path,
    int revision, {
    String? stamp,
  }) => _open(player, {
    'path': path,
    'revision': revision,
    // Absent when the core gave none: the runner takes no null.
    'stamp': ?stamp,
  });

  @override
  Future<void> keepAwake(bool on) async {
    try {
      await MethodChannel(
        'lalia/window',
        const StandardMethodCodec(),
        _messenger,
      ).invokeMethod<void>('awake', on);
    } on MissingPluginException {
      // Then the screen goes dark as always.
    } on PlatformException {
      // The same.
    }
  }

  @override
  Future<PlayerSurface> openFilm(
    int player,
    Film film,
    int revision, {
    int? sound,
    String? language,
    Set<int> skip = const {},
  }) => _open(player, {
    'session': film.session,
    'film': film.id,
    'size': film.size,
    'revision': revision,
    'sound': ?sound,
    'language': ?language,
    for (final number in skip) 'skip_$number': true,
  });

  Future<PlayerSurface> _open(int player, Map<String, Object> film) async {
    _opening.add(player);
    try {
      final answer = await _call<Map<Object?, Object?>>('open', {
        'player': player,
        ...film,
      });
      final tracks = _tracks(answer);
      final selected = _need<int?>(answer, 'sound');
      if (selected != null &&
          !tracks.any((t) => t.number == selected && t.playable)) {
        throw const FormatException('invalid sound');
      }
      final surface = PlayerSurface(
        texture: _need<int>(answer, 'texture'),
        durationMs: _need<int>(answer, 'duration_ms'),
        width: _need<int>(answer, 'width'),
        height: _need<int>(answer, 'height'),
        audio: _need<String?>(answer, 'audio'),
        tracks: tracks,
        sound: selected,
        hasSubtitles: answer?['has_subtitles'] == true,
      );
      if (_log != null) {
        // The channel can carry paths, tags and localized codec descriptions.
        // Only these literal labels and integers belong in a profile log.
        final codec = switch (answer?['video_codec']) {
          'h264' => 'H.264',
          'avdec_h265' => 'HEVC',
          'vp8dec' => 'VP8',
          'vp9dec' => 'VP9',
          'theoradec' => 'Theora',
          'avdec_mpeg4' => 'MPEG4',
          'avdec_mpeg2video' => 'MPEG2',
          _ => 'unknown',
        };
        final width = answer?['pixel_width'];
        final fps = switch (answer) {
          {'fps_n': final int n, 'fps_d': final int d} when n > 0 && d > 0 =>
            '$n/$d',
          _ => 'unknown',
        };
        _log(
          'open=$codec width=${width is int ? width : surface.width} '
          'height=${surface.height} fps=$fps',
        );
      }
      // Even a silent output can be replaced by the call's mix. The gain
      // belongs to the selected track and must survive that change.
      if (_opening.contains(player) &&
          (selected != null || surface.audio == 'available')) {
        _audible.add(player);
        // Restore before the first target can start playback.
        final sound = _sound.value;
        if (sound.level != 100 || sound.muted || sound.failed) {
          await _volume(player, sound);
        }
      }
      return surface;
    } on FormatException {
      throw const PlayerFailure('unknown');
    } on PlayerFailure catch (e) {
      if (e.kind != 'busy') _freed();
      rethrow;
    } finally {
      _opening.remove(player);
    }
  }

  final _failures = StreamController<SubtitleFailure>.broadcast();

  @override
  Stream<SubtitleFailure> get subtitleFailures => _failures.stream;

  @override
  Future<SubtitleList> subtitleTracks(int player) async {
    final answer = await _call<Map<Object?, Object?>>('subtitleTracks', {
      'player': player,
    });
    final count = _need<int>(answer, 'subtitles');
    if (count < 0 || count > 100) {
      throw const FormatException('invalid subtitle count');
    }
    final tracks = <SubtitleTrack>[];
    for (var number = 1; number <= count; number++) {
      T field<T>(String key) => _need<T>(answer, 'subtitle_${number}_$key');
      final title = field<String?>('title');
      final lower = title?.toLowerCase() ?? '';
      tracks.add(
        SubtitleTrack(
          number,
          playable: field<bool>('playable'),
          format: field<String?>('format'),
          language: field<String?>('language'),
          name: field<String?>('name'),
          title: title,
          isDefault: field<bool?>('default') ?? false,
          commentary: field<bool?>('commentary') ?? false,
          forced:
              field<bool?>('forced') == true ||
              RegExp(r'\b(forced|foreign parts only)\b').hasMatch(lower),
          hearing:
              field<bool?>('hearing') == true ||
              RegExp(r'\b(sdh|cc|hard of hearing)\b').hasMatch(lower),
          large: field<bool?>('large') ?? false,
        ),
      );
    }
    return (
      texture: _need<int>(answer, 'subtitle_texture'),
      tracks: tracks,
      languages: _need<String?>(answer, 'subtitle_languages') ?? '',
    );
  }

  @override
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
  }) => _call<void>('subtitle', {
    'player': player,
    'track': track,
    if (source != null) 'opening': source.opening,
    if (source != null) 'file': source.revision,
    'stream': ?source?.stream,
    if (offsetMs != 0) 'offset_ms': offsetMs,
    'width': width,
    'height': height,
    'lift': lift,
    'size': size,
    'serial': serial,
  });

  @override
  Future<void> target(int player, PlayerTarget target) =>
      _call<void>('target', {'player': player, ...target.toJson()});

  @override
  Future<void> close(int player) async {
    _opening.remove(player);
    _audible.remove(player);
    try {
      await _call<void>('close', {'player': player});
    } finally {
      // Even a failed close may have freed a slot for a waiting film.
      _freed();
    }
  }
}

// The same flat map crosses the Windows library boundary.
List<SoundTrack> _tracks(Map<Object?, Object?>? answer) {
  final count = _need<int?>(answer, 'tracks');
  if (count == null) {
    if (answer?['audio'] != 'refused') return const [];
    return [
      SoundTrack(
        1,
        playable: false,
        format: _need<String?>(answer, 'audio_format'),
      ),
    ];
  }
  if (count < 0 || count > 100) {
    throw const FormatException('invalid track count');
  }
  final tracks = <SoundTrack>[];
  for (var number = 1; number <= count; number++) {
    T field<T>(String key) => _need<T>(answer, 'track_${number}_$key');
    tracks.add(
      SoundTrack(
        number,
        playable: field<bool>('playable'),
        format: field<String?>('format'),
        language: field<String?>('language'),
        name: field<String?>('name'),
        title: field<String?>('title'),
        channels: field<int?>('channels'),
        isDefault: field<bool?>('default') ?? false,
        commentary: field<bool?>('commentary') ?? false,
      ),
    );
  }
  return tracks;
}

/// A failure's code as a kind: the device's own word, never empty.
String _kind(String code) => code.isEmpty ? 'unknown' : code;

T _need<T>(Map<Object?, Object?>? map, String key) => switch (map?[key]) {
  final T value => value,
  final other => throw FormatException('$key is ${other.runtimeType}, not $T'),
};

const Set<String> _known = {
  'aligned', 'position', 'stalled', 'resumed', 'slow', 'ended', 'error', //
};

/// One event of `lalia/player/events`, or null for one this version does
/// not know.  Throws [FormatException] on one that is not what it says.
PlayerEvent? decodeEvent(Object? message) {
  if (message is! Map<Object?, Object?>) {
    throw FormatException('event is ${message.runtimeType}, not a map');
  }
  final name = _need<String>(message, 'event');
  if (!_known.contains(name)) {
    // One a newer runner adds.  Of a player, it is heard as no more
    // than that the player said something; of none, it is nothing.
    return switch ((message['player'], message['revision'])) {
      (final int player, final int revision) => PlayerOther(player, revision),
      _ => null,
    };
  }
  final player = _need<int>(message, 'player');
  final revision = _need<int>(message, 'revision');
  if (name == 'error') {
    return PlayerBroke(
      player,
      revision,
      _kind(_need<String>(message, 'kind')),
      sound: _need<int?>(message, 'sound'),
    );
  }
  // Every other event says where the player is, and when: `at_us` is
  // microseconds of the monotonic clock, kept here as milliseconds.
  final positionMs = _need<int>(message, 'position_ms');
  final atMs = _need<int>(message, 'at_us') ~/ 1000;
  final rateMilli = _need<int>(message, 'rate_milli');
  final playing = _need<bool>(message, 'playing');
  final make = switch (name) {
    'aligned' => PlayerAligned.new,
    'position' => PlayerPosition.new,
    'stalled' => PlayerStalled.new,
    'resumed' => PlayerResumed.new,
    'slow' => PlayerSlow.new,
    _ => PlayerEnded.new,
  };
  return make(
    player,
    revision,
    positionMs: positionMs,
    atMs: atMs,
    rateMilli: rateMilli,
    playing: playing,
  );
}
