// A real player beside a real call. Build with -t tool/film_check.dart and
// run tool/linux-film.py, which starts two of these and listens to them.
import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:flutter/services.dart';
import 'package:flutter/widgets.dart' hide Row;
import 'package:lalia/core/frb/api.dart';
import 'package:lalia/core/frb/api/files.dart';
import 'package:lalia/core/frb_core.dart';
import 'package:lalia/core/player_device.dart';
import 'package:lalia/core/protocol.dart' show Row, generalChannel;
import 'package:lalia/core/voice.dart';
import 'package:lalia/ui/app.dart';
import 'package:lalia/ui/film.dart';
import 'package:lalia/ui/model.dart';
import 'package:lalia/ui/player_channel.dart';
import 'package:lalia/ui/store.dart';

import '../test/support/profiles.dart';
import '../test/support/until.dart';

Never fail(Object reason) {
  stdout.writeln('film_check: FAIL: $reason');
  exit(1);
}

void check(bool ok, Object reason) {
  if (!ok) fail(reason);
}

/// Says to the script what is so now, and waits until it has looked.
final _orders = StreamIterator(
  stdin.transform(utf8.decoder).transform(const LineSplitter()),
);
Future<void> say(String what) async {
  stdout.writeln('film_check: $what');
  check(await _orders.moveNext(), 'the script has gone');
  check(_orders.current == 'on', 'unexpected order ${_orders.current}');
}

typedef Report = ({
  int player,
  int revision,
  int ms,
  int us,
  bool mixed,
  int? shownNs,
  int? shownUs,
});

/// The channel as it is, and beside it what a check build says of the sound
/// and of the picture on the screen.
class _Tap implements BinaryMessenger {
  final reports = StreamController<Report>.broadcast(sync: true);
  BinaryMessenger get _real => ServicesBinding.instance.defaultBinaryMessenger;

  @override
  Future<ByteData?>? send(String channel, ByteData? message) =>
      _real.send(channel, message);

  @override
  Future<void> handlePlatformMessage(
    String channel,
    ByteData? data,
    PlatformMessageResponseCallback? callback,
  ) => throw UnsupportedError('nobody asks for it');

  @override
  void setMessageHandler(String channel, MessageHandler? handler) =>
      _real.setMessageHandler(
        channel,
        handler == null
            ? null
            : (message) {
                if (message != null) _report(message);
                return handler(message);
              },
      );

  void _report(ByteData message) {
    final event = const StandardMethodCodec().decodeEnvelope(message);
    if (event case {
      'event': 'position',
      'playing': true,
      'player': final int player,
      'revision': final int revision,
      'position_ms': final int ms,
      'at_us': final int us,
      'mixed': final bool mixed,
    }) {
      reports.add((
        player: player,
        revision: revision,
        ms: ms,
        us: us,
        mixed: mixed,
        shownNs: event['displayed_ns'] as int?,
        shownUs: event['copied_at_us'] as int?,
      ));
    }
  }
}

/// Posts files as the friend, in one message, and answers which one it is.
Future<String> _post(FrbCore core, String id, List<String> paths) async {
  final (session, chat) = (core.opened.sessionId, core.opened.defaultChatIdHex);
  final files = <DraftFileDto>[
    for (final path in paths)
      (await doAddDraftFile(
        sessionId: session,
        number: await doNextDraftFile(sessionId: session),
        chatIdHex: chat,
        path: path,
        original: true,
      ))!,
  ];
  final sent = await doSendPost(
    sessionId: session,
    chatIdHex: chat,
    clientMsgId: id,
    text: id,
    outsideCode: id,
    files: await doLookBeforeSend(sessionId: session, files: files),
  );
  return sent.item!;
}

Future<void> _prepare(String root) async {
  final ada = await foundCore('$root/ada', memberName: 'Ada');
  final bob = await joinCore(ada, '$root/bob', memberName: 'Bob');
  await bob.close();
  await ada.close();
}

Future<void> _wait(MyFilm film, bool Function() what, String why) {
  final done = Completer<void>();
  void look() {
    if (done.isCompleted) return;
    if (what()) {
      done.complete();
    } else if (film.phase == FilmPhase.cannotPlay) {
      fail('$why: ${film.problem}');
    }
  }

  film.addListener(look);
  look();
  return done.future.whenComplete(() => film.removeListener(look));
}

// The film can report the deletion after the store's last notification.
Future<void> waitForDeletion(MyFilm film) =>
    _wait(film, () => film.problem == PlayerFailure.gone, 'the deletion');

bool _together(VoiceView? voice) =>
    voice?.mine?.sound == VoiceSoundDto.running &&
    (voice!.places[generalChannel.id]?.isNotEmpty ?? false);

Future<void> _friend(Store store, FrbCore core) async {
  final path = Platform.environment['LALIA_FILM']!;
  await _post(core, 'other', ['$path.list.mp4', path]);
  final film = await _post(core, 'film', [path]);
  await until(store, (s) => s.voice != null);
  store.dispatch(DoVoice(JoinVoice(generalChannel.id)));
  await until(store, (s) => s.voice!.mine?.sound == VoiceSoundDto.running);
  await say('friend is in');
  final press = HoldPress(store.state.voice!.mine!.join, 1, HoldSource.key, 1);
  store.dispatch(DoVoice(Talk(press)));
  await until(store, (s) => s.voice!.mine!.mic == VoiceMicDto.on_);
  await say('friend talks');
  store.dispatch(DoVoice(Hush(press)));
  await until(store, (s) => s.voice!.mine!.mic == VoiceMicDto.off);
  await say('friend is quiet');
  await doWithdrawPost(
    forGood: false,
    sessionId: core.opened.sessionId,
    chatIdHex: core.opened.defaultChatIdHex,
    opId: 'gone',
    targetUiIdHex: film,
  );
  await say('deleted');
}

Future<void> _watch(Store store, _Tap tap) async {
  var last = (
    player: 0,
    revision: 0,
    ms: 0,
    us: 0,
    mixed: false,
    shownNs: null as int?,
    shownUs: null as int?,
  );
  // Within one wish the film never goes back, whatever happens to the sound.
  tap.reports.stream.listen((report) {
    if (report.player == last.player && report.revision == last.revision) {
      check(report.ms >= last.ms, 'the film went back: $last, then $report');
      if (report.mixed != last.mixed) {
        stdout.writeln(
          'film_check: mixed=${report.mixed} at ${report.ms} ms, the film '
          'stood ${(report.us - last.us) ~/ 1000 - (report.ms - last.ms)} ms',
        );
      }
    }
    last = report;
  });

  /// Until it has played on for [ms] on the way [mixed]. Answers how far the
  /// quickest picture came after its sound. A busy computer draws others
  /// later, but none earlier, so only this one tells the film's own shift,
  /// and only among many pictures.
  Future<int> plays(
    MyFilm film, {
    required bool mixed,
    int ms = 1500,
    int atLeast = 3,
  }) async {
    int? from;
    // The time of each picture, and how far from its sound it was drawn.
    final pictures = <int, int>{};
    await for (final r in tap.reports.stream) {
      if (r.mixed != mixed) continue;
      from ??= r.ms;
      if ((r.shownNs, r.shownUs) case (final pts?, final copied?)) {
        // Where the sound was when the picture was drawn.
        final due = r.ms - (r.us - copied) ~/ 1000;
        pictures[pts ~/ 1000000] = pts ~/ 1000000 - due;
      }
      if (r.ms >= from + ms && pictures.length >= atLeast) break;
    }
    final late = pictures.values.map((ms) => -ms).toList()..sort();
    check(late.length >= atLeast, 'the picture stands still: $pictures');
    check(film.phase == FilmPhase.playing, 'shown as ${film.phase}');
    stdout.writeln('film_check: pictures late by $late');
    return late.first;
  }

  await until(store, (s) => s.voice != null);
  // The friend has posted. Play fetches the file over the Link.
  Future<void> open(String text, int part) async {
    Row? row(UiState s) => s.core.rows
        .where((row) => row.text == text && row.files.length > part)
        .firstOrNull;
    await until(store, (s) => row(s) != null);
    store.playPosted(row(store.state)!, part);
  }

  // Nothing in a file leads the player to another one.
  await open('other', 0);
  await _wait(
    store.film!,
    () => store.film!.problem == 'unsupported',
    'a list instead of a film',
  );
  await say('refused');

  await open('film', 0);
  var film = store.film!;
  final alone = await plays(film, mixed: false, atLeast: 25);
  await say('alone');

  store.dispatch(DoVoice(JoinVoice(generalChannel.id)));
  await until(store, (s) => _together(s.voice));
  final together = await plays(film, mixed: true, atLeast: 25);
  // The call must not add to it more than two pictures' time.
  stdout.writeln('film_check: pictures late by $alone, in a call $together ms');
  check((together - alone).abs() <= 80, 'the call moves picture from sound');
  await say('together');

  // The friend talks now. My microphone hears my own loudspeaker.
  await until(store, (s) => s.voice!.places[generalChannel.id]!.single.mic);
  await plays(film, mixed: true, ms: 3000);
  await say('heard');
  final off = store.state.channelPrefs.effectsOff;
  check(!off.contains(VoiceEffect.echo), 'echo removal is off');
  check(off.contains(VoiceEffect.noise), 'noise suppression is on');
  final join = store.state.voice!.mine!.join;
  var held = HoldPress(join, 1, HoldSource.key, 1);
  store.dispatch(DoVoice(Talk(held)));
  await until(store, (s) => s.voice!.mine!.mic == VoiceMicDto.on_);
  await plays(film, mixed: true, ms: 4000);
  await say('microphone');
  await plays(film, mixed: true, ms: 4000);
  await say('I talk');
  // The canceller may still learn in the first press, but not in the fourth.
  for (var press = 2; press <= 4; press++) {
    store.dispatch(DoVoice(Hush(held)));
    await until(store, (s) => s.voice!.mine!.mic == VoiceMicDto.off);
    held = HoldPress(join, 1, HoldSource.key, press);
    store.dispatch(DoVoice(Talk(held)));
    await until(store, (s) => s.voice!.mine!.mic == VoiceMicDto.on_);
    await plays(film, mixed: true, ms: 2500);
  }
  await say('I talk again');
  store.dispatch(DoVoice(Hush(held)));
  await until(store, (s) => s.voice!.mine!.mic == VoiceMicDto.off);

  film.pause();
  await _wait(film, () => film.phase == FilmPhase.standing, 'pause');
  final stood = film.positionMs;
  await say('paused');
  check(film.positionMs == stood, 'moved while paused');

  film.jump(12000);
  await _wait(film, () => film.phase == FilmPhase.standing, 'jump');
  check(film.positionMs == 12000, 'jumped to ${film.positionMs}');
  await say('jumped');
  check(film.surface!.sound == 1, 'expected the first sound');
  final sound = store.player! as ChannelPlayerDevice;
  await sound.volume(100, muted: true);
  film.chooseSound(2);
  await _wait(film, () => film.phase == FilmPhase.standing, 'change sound');
  check(film.surface!.sound == 2, 'the new player has the wrong sound');
  check(film.positionMs == 12000, 'sound change moved to ${film.positionMs}');
  film.play();
  await plays(film, mixed: true, ms: 2000);
  await say('muted');
  await sound.volume(100, muted: false);
  await plays(film, mixed: true);
  await say('changed sound');
  final end = film.surface!.durationMs;
  film.jump(end - 1000);
  await _wait(film, () => film.phase == FilmPhase.end, 'the end');
  check(film.positionMs == end, 'ended at ${film.positionMs}');
  await say('end');
  film.play();
  await plays(film, mixed: true, ms: 500);

  store.dispatch(const DoVoice(LeaveVoice()));
  await until(store, (s) => s.voice!.mine == null);
  await plays(film, mixed: false);
  final watched = film;
  final gone = waitForDeletion(watched);
  await say('left');
  await gone;
  check(watched.phase == FilmPhase.cannotPlay, 'shown as ${watched.phase}');

  // Now the call is there before the film.
  store.closeFilm();
  await say('closed');
  store.dispatch(DoVoice(JoinVoice(generalChannel.id)));
  await until(store, (s) => _together(s.voice));
  await open('other', 1);
  film = store.film!;
  await plays(film, mixed: true);
  final closed = _wait(film, () => film.phase == FilmPhase.closed, 'sleep');
  await say('opened in a call');
  // The system says that the computer goes to sleep, which ends the film. The
  // call ends by the clocks, and those say that it did not sleep.
  await closed;
  check(store.film == null, 'the film is still shown');
  check(store.state.voice!.mine != null, 'the call ended with the film');
  store.dispatch(const DoVoice(LeaveVoice()));
  await until(store, (s) => s.voice!.mine == null);
  await say('asleep');
}

Future<void> _run() async {
  WidgetsFlutterBinding.ensureInitialized();
  final role = Platform.environment['LALIA_FILM_CHECK']!;
  final root = Platform.environment['LALIA_FILM_PROFILES']!;
  if (role == 'prepare') {
    await _prepare(root);
  } else {
    final tap = _Tap();
    final core = await FrbCore.openLocal(
      dataDir: '$root/$role',
      localOnly: true,
    );
    final store = Store(
      core,
      clientId: role,
      player: ChannelPlayerDevice(messenger: tap),
    );
    runApp(LaliaApp(store: store));
    // Before that both would be lost: what was saved is read then.
    await until(store, (s) => s.voice != null);
    // Each side talks only while the check says so.
    store.dispatch(const DoVoice(ChooseWay(VoiceWayDto.hold)));
    // As the person's switch does it. Echo removal is off at first, and the
    // check measures what it does. The noise suppression takes the even tones
    // of the check for noise, now and then.
    final settings = store.state.channelScope;
    store
      ..dispatch(SetVoiceEffect(settings, VoiceEffect.echo, true))
      ..dispatch(SetVoiceEffect(settings, VoiceEffect.noise, false));
    await (role == 'ada' ? _watch(store, tap) : _friend(store, core));
    check(await store.requestExit(), 'could not close');
  }
  stdout.writeln('film_check: PASS');
  await stdout.flush();
  exit(0);
}

void main() => runZonedGuarded(_run, (error, trace) => fail('$error\n$trace'));
