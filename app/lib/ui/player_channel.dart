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
class ChannelPlayerDevice implements PlayerDevice, FilmDevice, LocalSound {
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

  // The room and the host preview share one player at a time. Keep this
  // preference on the device, separate from any room or playback target.
  int? _opening;
  int? _audible;
  final _sound = ValueNotifier((level: 100, muted: false, failed: false));
  @override
  ValueListenable<SoundLevel> get chosen => _sound;

  @override
  void beginAt(int level) =>
      _sound.value = (level: level, muted: false, failed: false);

  @override
  ValueListenable<SoundLevel>? get sound => _audible == null ? null : _sound;

  @override
  Future<void> volume(int level, {required bool muted}) async {
    final player = _audible;
    if (player == null) return;
    final next = (level: level.clamp(0, 100), muted: muted, failed: false);
    _sound.value = next;
    try {
      await _call<void>('volume', {
        'player': player,
        'level': next.level,
        'muted': muted,
      });
    } on PlayerFailure {
      // A late refusal must not undo a later drag or a new player.
      if (player == _audible && _sound.value == next) {
        _sound.value = (level: next.level, muted: muted, failed: true);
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
  Future<PlayerSurface> openFilm(int player, Film film, int revision) =>
      _open(player, {
        'session': film.session,
        'film': film.id,
        'size': film.size,
        'revision': revision,
      });

  Future<PlayerSurface> _open(int player, Map<String, Object> film) async {
    _opening = player;
    _audible = null;
    final answer = await _call<Map<Object?, Object?>>('open', {
      'player': player,
      ...film,
    });
    try {
      final surface = PlayerSurface(
        texture: _need<int>(answer, 'texture'),
        durationMs: _need<int>(answer, 'duration_ms'),
        width: _need<int>(answer, 'width'),
        height: _need<int>(answer, 'height'),
        audio: _need<String?>(answer, 'audio'),
        audioFormat: _need<String?>(answer, 'audio_format'),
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
      if (_opening == player && surface.audio == 'available') {
        _audible = player;
        // Restore before the first target can start playback.
        final sound = _sound.value;
        if (sound.level != 100 || sound.muted || sound.failed) {
          await volume(sound.level, muted: sound.muted);
        }
      }
      return surface;
    } on FormatException {
      throw const PlayerFailure('unknown');
    }
  }

  @override
  Future<void> target(int player, PlayerTarget target) =>
      _call<void>('target', {'player': player, ...target.toJson()});

  @override
  Future<void> close(int player) {
    if (_opening == player) _opening = null;
    if (_audible == player) _audible = null;
    return _call<void>('close', {'player': player});
  }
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
    return PlayerBroke(player, revision, _kind(_need<String>(message, 'kind')));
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
