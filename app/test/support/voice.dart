import 'dart:async';

import 'package:flutter/services.dart' show PlatformException;
import 'package:flutter_test/flutter_test.dart' show expect, isNotNull;
import 'package:lalia/core/share.dart';
import 'package:lalia/core/protocol.dart';
import 'package:lalia/core/voice.dart';

import 'player.dart' show Staged;
import 'voice_model.dart';

PostedFilm? _film(String? place) => isFilm(place)
    ? switch (place!.split('\n')) {
        [_, final chat, final item] => (chat, item, 0),
        _ => null,
      }
    : null;

/// One frame of [told], as the core gives it.
VoiceView viewOf(
  Told told, {
  VoiceNoticeDto? notice,
  SharedWindowDto? window,
  bool relayLimited = false,
  bool hasWorker = true,
  VoiceOutgoingDto outgoing = VoiceOutgoingDto.quiet,
}) => (
  mine: switch (told.mine) {
    null => null,
    final mine => MyVoiceDto(
      join: BigInt.from(mine.join),
      chatIdHex: '',
      outgoing: outgoing,
      mic: switch (mine.mic) {
        Mic.off => VoiceMicDto.off,
        Mic.opening => VoiceMicDto.opening,
        Mic.on => VoiceMicDto.on_,
      },
      opening: mine.opening == null ? null : BigInt.from(mine.opening!),
      unheard: switch (mine.unheard) {
        null => null,
        Unheard.noMicrophone => VoiceUnheardDto.noMicrophone,
        Unheard.refused => VoiceUnheardDto.refused,
        Unheard.failed => VoiceUnheardDto.failed,
      },
      muted: mine.muted,
      sound: switch (mine.sound) {
        Sound.starting => VoiceSoundDto.starting,
        Sound.running => VoiceSoundDto.running,
        Sound.listenOnly => VoiceSoundDto.listenOnly,
      },
      share: switch (mine.share) {
        null => null,
        '' => const MyShareDto(picking: true, viewers: [], relayLimited: false),
        final words => MyShareDto(
          picking: false,
          relayLimited: relayLimited,
          viewers: words == 'nobody watches' ? [] : [words.split(' ').first],
          sound: switch (mine.shareSound) {
            null => null,
            (final app, final plays) => MySoundDto(
              number: BigInt.one,
              app: window?.picked ?? soundApp(app),
              plays: plays,
            ),
          },
          window: window,
        ),
      },
    ),
  },
  place: isFilm(told.mine?.place) ? null : told.mine?.place,
  film: _film(told.mine?.place),
  films: {
    for (final MapEntry(key: place, value: people) in told.people.entries)
      ?_film(place): _people(told, people),
  },
  filmNames: const {},
  places: {
    for (final MapEntry(key: chat, value: people) in told.people.entries)
      if (!isFilm(chat)) chat: _people(told, people),
  },
  notice: notice,
  way: switch (told.way) {
    Way.speak => VoiceWayDto.speak,
    Way.hold => VoiceWayDto.hold,
    Way.always => VoiceWayDto.always,
  },
  muted: told.muted,
  hasWorker: hasWorker,
);

List<VoicePersonDto> _people(Told told, List<Person> people) => [
  for (final p in people)
    VoicePersonDto(
      deviceHex: 'device ${p.name}',
      memberIdHex: p.member ?? '',
      name: p.name,
      mic: p.mic,
      muted: p.muted,
      relayed: p.relayed,
      volume: told.volumes[p.member] ?? 100,
      place: told.places[p.member]?.$1 ?? 0,
      ownPlace: told.places[p.member]?.$2 ?? false,
      stream: switch (p.shares) {
        null => null,
        final shares => StreamDto(
          stream: BigInt.one,
          width: 1280,
          height: 720,
          state: StreamStateDto.values.byName(shares.name),
          sound: p.appVolume,
        ),
      },
      sign: switch (p.sign) {
        null => null,
        'Cannot play it' => FilmSignDto.cannotPlay,
        _ => FilmSignDto.paused,
      },
      loaded: 0,
    ),
];

/// I am in voice in [chat], alone.
VoiceView inVoice(String chat, {VoiceOutgoingDto? outgoing, int join = 1}) =>
    viewOf((
      mine: (
        join: join,
        place: chat,
        mic: outgoing == null ? Mic.off : Mic.on,
        opening: outgoing == null ? null : 1,
        unheard: null,
        muted: false,
        sound: Sound.running,
        share: null,
        shareSound: null,
      ),
      people: const {},
      volumes: const {},
      places: const {},
      notice: null,
      way: Way.hold,
      muted: false,
    ), outgoing: outgoing ?? VoiceOutgoingDto.quiet);

/// Without a name it is [allApps].
SoundAppDto soundApp(String name) =>
    SoundAppDto(name: name, program: name.toLowerCase());

/// A core whose voice does what the test says, when the test says it.
class StagedVoice extends Staged implements VoiceCore {
  // At once, so that the app has seen all that the test has told.
  final told = StreamController<VoiceView>(sync: true);
  final done = <VoiceDeed>[];
  final staged = StagedPictures();
  var showsScreens = true;
  @override
  PictureDevice? get pictures => showsScreens ? staged : null;

  /// The apps with a stream. Null: this version cannot share them.
  List<String>? apps = const ['Game', 'Web'];

  /// Those of them that are paused.
  var paused = const <String>{};

  /// Those that belong to the window of any process, and the last one asked.
  var ofWindow = const <String>{};
  int? askedFor;

  /// The sound server has not answered yet, once it is asked.
  Completer<void>? asksServer;
  var serverGone = false;
  @override
  Future<List<ListedApp>?> soundApps({int? window}) async {
    askedFor = window;
    await asksServer?.future;
    if (serverGone) throw PlatformException(code: 'server');
    return apps
        ?.map(
          (app) => (
            app: soundApp(app),
            plays: !paused.contains(app),
            window: window != null && ofWindow.contains(app),
          ),
        )
        .toList();
  }

  @override
  Stream<VoiceView> get voice => told.stream;

  @override
  void doVoice(VoiceDeed deed) => done.add(deed);

  /// In milliseconds.
  int Function() clock = () => 0;

  @override
  int filmClock() => clock() * 1000;
}

/// The chats of [chats] in a network, as the new core gives them.
Snapshot network(Chats chats) => Snapshot(
  rev: 1,
  online: true,
  chats: [
    for (final MapEntry(key: id, value: name) in chats.entries)
      id == generalChannel.id
          ? generalChannel
          : Chat(id: id, name: name, kind: 'dm', encrypted: true),
  ],
  rows: const [],
  defaultChat: generalChannel.id,
  localEndpoint: '1' * 64,
  networkId: '0' * 64,
);

/// Textures without a runner. Each one that is opened must be closed.
class StagedPictures implements PictureDevice {
  final open_ = <int, (String, BigInt)>{};
  var _made = 0;

  @override
  Future<int?> open(String device, BigInt stream) async {
    open_[++_made] = (device, stream);
    return _made;
  }

  @override
  Future<void> close(int texture) async =>
      expect(open_.remove(texture), isNotNull);
}
