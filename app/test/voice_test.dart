// What the screens show of voice, and what they ask the core for, after any
// history. The core here is a script: a real node cannot be made to tell
// late, to lose a Link or to close at a moment that the test chooses. The
// real one is in frb_voice_test.dart.
import 'dart:async';
import 'dart:io';
import 'dart:ui' show KeyData, KeyEventType;

import 'package:flutter/gestures.dart' show PointerDeviceKind, kBackMouseButton;
import 'package:flutter/material.dart' hide Row;
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:hegeltest_flutter/hegeltest_flutter.dart'
    show TestCase, booleans, integers, sampled;
import 'package:lalia/core/protocol.dart' show generalChannel;
import 'package:lalia/core/voice.dart';
import 'package:lalia/core/voice_runner.dart' show AudioDevices;
import 'package:lalia/ui/hint.dart';
import 'package:lalia/ui/ident.dart';
import 'package:lalia/ui/model.dart'
    show
        ChoosingTalk,
        DismissVoiceNotice,
        DoVoice,
        FilmRooms,
        HoldTalk,
        LetGo,
        OpenSettings,
        SelectChat,
        SendVoice,
        SetNoiseChoice,
        TalkShortcut,
        UiEvent,
        UiState,
        VoiceControls,
        VoiceEnded,
        VoiceTold,
        WindowFocusChanged,
        step,
        voiceSigns;
import 'package:lalia/ui/store.dart';
import 'package:lalia/ui/theme.dart';
import 'package:lalia/ui/voice.dart' show VoiceRow;
import 'package:lalia/ui/voice_audio.dart' show VoiceAudio;
import 'package:lalia/ui/voice_menu.dart' show VoiceMenu;
import 'package:lalia/ui/voice_places.dart' show VoicePlaces;

import 'scale_test.dart' show checkFit;
import 'support/app.dart';
import 'support/fonts.dart';
import 'support/hegel.dart';
import 'support/room.dart' show tabTo;
import 'support/voice.dart';
import 'support/voice_model.dart';
import 'support/voice_on.dart';

final _general = generalChannel.id;
final _dm = 'd' * 64;
final Chats _chats = {_general: 'General', _dm: 'Mira'};
final _mira = 'b' * 64, _jo = 'c' * 64;

final _talkKey = LogicalKeyboardKey.f9;

/// Every way in which the core ends or changes my part, with its words.
enum _Notice {
  mutedBy('Mira muted you. You can talk again.'),
  removedBy('Mira removed you from voice.'),
  movedTo('Voice moved to your other device.'),
  noAccess('You have no access to voice here.'),
  micFailed(null),
  soundFailed('The sound stopped, so you left voice.'),
  shareEnded('Sharing stopped: the window closed, or your desktop ended it.'),
  shareFailed('You are not sharing: the desktop broke.'),
  shareSoundFailed('The sound of the app stopped. You are still sharing.'),
  filmDeleted('The video was deleted.'),
  filmUnshared('This film is no longer shared.'),
  watchEnded('Mira stopped sharing.'),
  connectionLost('The connection was lost, so you left voice.');

  const _Notice(this.words);

  /// Null: the bar says it by itself, with the reason.
  final String? words;
}

const _weights = {
  'open the other chat': 2,
  'focus': 2,
  'escape': 1,
  'talk key repeats': 2,
  'type': 2,
  'every link is lost': 1,
  'voice ends': 1,
  'the chats stop': 1,
  'join here': 8,
  'the core hears all': 12,
  'the app hears the newest': 6,
  'the microphone opens': 12,
  'press the button': 8,
  'lift the button': 8,
  'talk key down': 8,
  'out and in again at once': 3,
  'try again': 12,
  'open the voice settings': 8,
  'open the places': 8,
  'choose a way': 8,
  'the worker sends or stops': 10,
  'take somebody': 14,
  'press a switch': 8,
  'choose noise suppression': 6,
  'drag on': 8,
};

/// What VoiceAudio needs: the join [join] of mine, with [mic].
VoiceTold _audio(
  int join,
  Mic mic, {
  Way way = Way.hold,
  Sound sound = Sound.running,
  List<Person>? there,
  String? share,
  VoiceNoticeDto? notice,
}) {
  final Told told = (
    mine: (
      join: join,
      place: _general,
      mic: mic,
      opening: mic == Mic.off ? null : 1,
      unheard: null,
      muted: false,
      sound: sound,
      share: share,
      shareSound: null,
    ),
    people: {_general: ?there},
    volumes: const {},
    places: const {},
    notice: null,
    way: way,
    muted: false,
  );
  return VoiceTold(viewOf(told, notice: notice));
}

const Told _nowhere = (
  mine: null,
  people: {},
  volumes: {},
  places: {},
  notice: null,
  way: Way.hold,
  muted: false,
);

const _runner = MethodChannel('lalia/voice');

/// What the sound worker says about its devices and switches. One that could
/// not read the list has [failed] and names no device.
List<Object?> _devicesOf(
  int revision,
  List<Object?> effects, {
  int channels = 2,
  int output = 0xffffffff,
  bool mic = true,
  String goneOutput = '',
  String missing = '',
  bool failed = false,
  bool fallback = false,
}) => [
  revision,
  1,
  goneOutput.isEmpty ? output : 0xfffffffe,
  missing.isEmpty ? 0xffffffff : 0xfffffffe,
  effects,
  channels,
  [
    if (!failed) ...[
      [4, 'Speakers', ''],
      [8, 'Headset', 'USB'],
    ],
  ],
  [
    if (mic && !failed) [7, 'Desk mic', ''],
  ],
  goneOutput,
  missing,
  missing.isNotEmpty,
  failed,
  fallback,
];

Future<void> _tell(WidgetTester tester, String what, List<Object?> list) =>
    tester.binding.defaultBinaryMessenger.handlePlatformMessage(
      _runner.name,
      _runner.codec.encodeMethodCall(MethodCall(what, list)),
      null,
    );

Future<void> _tellDevices(WidgetTester tester, List<Object?> list) =>
    _tell(tester, 'devices', list);

class _Broken extends StagedVoice {
  @override
  void doVoice(VoiceDeed deed) => throw StateError('no session');
}

/// What is rare and must have happened in a run.
final _reached = <String, int>{};
void _reach(String what) => _reached[what] = (_reached[what] ?? 0) + 1;

class _World {
  _World(this.tc, this.tester, {required this.wide});
  final TestCase tc;
  final WidgetTester tester;
  final bool wide;
  final core = StagedVoice();
  late final screen = VoiceScreen(_chats, showsScreens: core.showsScreens);
  late final Store store;

  // The core's side: what is true, and how much of it was told.
  Mine? mine;
  var people = <String, List<Person>>{};
  final volumes = <String, int>{};
  final own = <String, int>{};

  /// What the sound worker was asked for last, and what it does.
  List<Object?> wished = const [], inForce = const [];
  final retries = <Object?>[];
  var _tries = 0, _effectCalls = 0;
  VoiceNoticeDto? notice;
  var way = Way.speak;

  /// My own mute, and the one that counts now.
  var muted = false, _mutedNow = false;
  var _pressed = false, _openings = 0;

  /// The worker is encoding. Its transport has accepted nothing yet.
  var _encoding = false;

  /// What the worker of this join said last of that. It says it once, and
  /// again to whoever begins to listen.
  (int, bool)? _saidSent;

  /// What the worker was told last of how sure it must be, and what it said.
  int? wishedMark;
  var _level = false;
  var _joins = 0, _heard = 0;
  var ended = false, broken = false;

  // The person's side.
  final typed = <String, String>{};
  var keyDown = false;
  TestGesture? pointer;

  /// The hand that drags somebody, and where it is.
  (TestGesture, Offset)? dragging;

  void did(String what) {
    // A run that stands still has printed how it came there.
    if (Platform.environment.containsKey('VOICE_TRACE')) debugPrint(what);
    tc.note(what);
  }

  String get open => store.state.activeChat!;

  Future<void> start() async {
    tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(_runner, (
      call,
    ) async {
      if (call.method == 'effects') {
        _effectCalls++;
        wished = call.arguments as List<Object?>;
      }
      if (call.method == 'tryStrong') retries.add(call.arguments);
      if (call.method == 'threshold') wishedMark = call.arguments as int?;
      if (call.method == 'signs') {
        // It answers from another thread, never within the call.
        await null;
        if (_saidSent case (final opening, final on)?) {
          await _tell(tester, 'sending', [opening, on]);
        }
      }
      return null;
    });
    // Some versions of Lalia cannot show shared screens. Few histories would
    // come to one by themselves, so these begin beside one.
    core.showsScreens = tc.draw(integers(min: 0, max: 2)) > 0;
    if (!core.showsScreens) {
      people[_general] = [Person('Jo', member: _jo, shares: Shares.offered)];
      muted = _mutedNow = true;
      mine = _joined(_general);
      _now(sound: Sound.running);
    }
    store = await pumpApp(
      tester,
      key: this,
      core: core,
      // Two shared screens and all sentences of the bar leave the list room
      // for everybody in voice.
      size: wide ? const Size(1280, 1100) : const Size(370, 720),
      disposeAtEnd: false,
    );
    core.out.add(network(_chats));
    tell();
    await tester.pumpAndSettle();
  }

  /// The newest state reaches the app.
  void tell() {
    final Told now = (
      mine: mine,
      people: {for (final e in people.entries) e.key: List.of(e.value)},
      volumes: Map.of(volumes),
      places: {
        _mira: (own[_mira] ?? 0, own.containsKey(_mira)),
        _jo: (own[_jo] ?? -36, own.containsKey(_jo)),
      },
      notice: switch (notice) {
        null => null,
        final n => (n.number.toInt(), _Notice.values.byName(n.kind.name).words),
      },
      way: way,
      muted: muted,
    );
    core.told.add(viewOf(now, notice: notice));
    final another = mine?.join != screen.told?.mine?.join;
    screen.tell(now);
    if (another && mine != null) {
      if (_saidSent case (final opening, final on)?) {
        screen.hearSent(opening, on: on);
      }
    }
  }

  void _say(_Notice kind) => notice = VoiceNoticeDto(
    number: (notice?.number ?? BigInt.zero) + BigInt.one,
    kind: VoiceNoticeKindDto.values.byName(kind.name),
    name: 'Mira',
    reason: kind == _Notice.shareFailed ? 'the desktop broke' : null,
  );

  Mine _joined(String chat) {
    _saidSent = null;
    return (
      join: ++_joins,
      place: chat,
      mic: Mic.off,
      opening: null,
      unheard: null,
      muted: way != Way.hold && _mutedNow,
      sound: Sound.starting,
      share: null,
      shareSound: null,
    );
  }

  /// The screens of the others in my place.
  void _screens(Shares? Function(Person) now, {int? Function(Person)? volume}) {
    final here = people[mine?.place];
    if (here == null) return;
    people[mine!.place] = [
      for (final p in here)
        p.shares == null ? p : p.sharing(now(p), volume?.call(p)),
    ];
  }

  void _now({Mic? mic, Sound? sound, (Unheard?,)? unheard}) {
    final was = mine;
    if (was == null) return;
    final next = mic ?? was.mic;
    mine = (
      join: was.join,
      place: was.place,
      mic: next,
      opening: next == Mic.off ? null : _openings,
      unheard: unheard == null ? was.unheard : unheard.$1,
      muted: way != Way.hold && _mutedNow,
      sound: sound ?? was.sound,
      share: was.share,
      shareSound: was.shareSound,
    );
  }

  void _share(String? share, {((String, bool)?,)? sound}) {
    final was = mine;
    if (was == null) return;
    mine = (
      join: was.join,
      place: was.place,
      mic: was.mic,
      opening: was.opening,
      unheard: was.unheard,
      muted: was.muted,
      sound: was.sound,
      share: share,
      shareSound: share?.isEmpty ?? true
          ? null
          : sound == null
          ? was.shareSound
          : sound.$1,
    );
  }

  /// The one rule of the core: whether the microphone is wanted.
  void _decide() {
    final now = mine;
    final wanted =
        now != null &&
        now.sound != Sound.listenOnly &&
        (way == Way.hold ? _pressed : !_mutedNow);
    if (!wanted) {
      _now(mic: Mic.off);
    } else if (now.mic == Mic.off) {
      _openings++;
      // Nothing of it has left yet, whatever the one before did.
      _encoding = false;
      _now(mic: Mic.opening, unheard: (null,));
    }
    if (mine == null || mine!.mic == Mic.off) _encoding = false;
  }

  void _shut({required bool byMe}) {
    _pressed = false;
    _mutedNow = true;
    if (byMe) muted = true;
  }

  /// The core does the next thing that it was asked for.
  void hear() {
    switch (core.done[_heard++]) {
      case JoinVoice(:final chat):
        if (mine?.place == chat) return;
        if (mine == null) _mutedNow = muted;
        final why = mine?.unheard;
        _pressed = false;
        mine = _joined(chat);
        if (_mutedNow) _now(unheard: (why,));
        _screens((_) => Shares.offered);
      case LeaveVoice():
        mine = null;
      case Talk(:final join):
        if (mine?.join != join.toInt() || way != Way.hold) return;
        _pressed = true;
      case Hush():
        _pressed = false;
      case MuteMic(:final join, :final on):
        if (mine?.join != join.toInt() || way == Way.hold) return;
        muted = _mutedNow = on;
      case ChooseWay(way: final next):
        way = Way.values.byName(next.name);
        _pressed = false;
      case SetVolume(:final member, :final percent):
        volumes[member] = percent;
      case PlacePerson(:final member, :final degrees?):
        own[member] = degrees;
      case PlacePerson(:final member):
        own.remove(member);
      case ResetPlaces():
        own.clear();
      case ShareScreen():
        if (mine?.share == null) _share('');
      case StopShare():
        _share(null);
      case ShareSound(:final app):
        _share(mine?.share, sound: (app == null ? null : (app.name, false),));
      case SetAppVolume(:final device, :final percent):
        _screens(
          (p) => p.shares,
          volume: (p) => 'device ${p.name}' == device ? percent : p.appVolume,
        );
      case WatchStream(:final device):
        _screens(
          (p) =>
              'device ${p.name}' == device ? Shares.starting : Shares.offered,
        );
      case StopWatching():
        _screens((_) => Shares.offered);
      case ReadVoiceAgain():
        broken = false;
      case JoinFilm() || PressFilm() || SignFilm():
        fail('There is no film here.');
    }
    _decide();
  }

  bool get unheard => !ended && _heard < core.done.length;

  /// A click beside the panel closes it. What it covers needs one before.
  Future<void> _press(Finder what) async {
    if (what.hitTestable().evaluate().isEmpty) await closePanel();
    await _tap(what);
    screen.close();
  }

  Future<void> _tap(Finder what) async {
    await tester.tap(what);
    await tester.pumpAndSettle();
  }

  Future<void> _inPanel(Finder what) async {
    await tester.ensureVisible(what);
    await tester.pumpAndSettle();
    await _tap(what);
  }

  Future<void> _openPanel() async {
    boxHadKeyboard = _boxHasKeyboard;
    await _tap(byHint('Voice settings'));
    screen.panel = Panel.switches;
  }

  Future<void> _openPlaces() async {
    await _inPanel(find.text('Places'));
    screen.panel = Panel.places;
  }

  Future<void> closePanel() async {
    if (screen.panel == Panel.closed) return;
    await _tap(byHint('Voice settings'));
    screen.close();
  }

  Finder _spot(String member) => byId(ident('voice-spot', member));

  /// What the hand did, however many steps it took.
  void _handAsked(String member) {
    for (final deed in core.done.skip(screen.asked.length)) {
      expect((deed as PlacePerson).member, member);
      screen.tunePlace(member, deed.degrees);
    }
  }

  Map<String, Future<void> Function()> _panelDeeds() {
    final panel = screen.panel;
    final there = screen.movable;
    return {
      if (panel == Panel.closed)
        'open the voice settings': _openPanel
      else
        'close the voice settings': closePanel,
      // From wherever the panel is, as it seldom stays open for long.
      if (panel != Panel.places) ...{
        'press a switch': () => _pressSwitch(twice: tc.draw(booleans())),
        'choose noise suppression': () {
          final others = Noise.values.where((n) => n != screen.noise);
          return _chooseNoise(tc.draw(sampled(others.toList())));
        },
      },
      if (there.isNotEmpty &&
          dragging == null &&
          (panel == Panel.places || screen.placesOffered))
        'take somebody': _take,
      if (panel == Panel.switches) ...{
        if (screen.failure != null) 'try Strong again': _retry,
        'choose a way': () async {
          final to = tc.draw(sampled(Way.values));
          did('  ${to.words}');
          await _inPanel(find.text(to.words));
          screen.choose(to);
        },
        if (screen.told!.way == Way.speak) ...{
          if (screen.mark != null || _level)
            'set the mark': () async {
              final slider = find.descendant(
                of: byId('voice-mark'),
                matching: find.byType(Slider),
              );
              await tester.ensureVisible(slider);
              await tester.pumpAndSettle();
              final at = tc.draw(sampled([0.1, 0.5, 0.9]));
              final box = tester.getRect(slider);
              await tester.tapAt(
                Offset(box.left + box.width * at, box.center.dy),
              );
              await tester.pumpAndSettle();
              screen.mark = store.state.channelPrefs.speechMark;
              expect(screen.mark, closeTo(100 * at, 10));
            },
          if (screen.mark != null)
            'the mark back to automatic': () async {
              await _inPanel(find.text('Reset to automatic'));
              screen.mark = null;
            },
          'the worker says how sure it is': () async {
            _level = true;
            await _tell(tester, 'level', [_openings, 40, 55]);
            await tester.pumpAndSettle();
          },
        },
        if (screen.placesOffered) 'open the places': _openPlaces,
      },
      if (panel == Panel.places) ...{
        'back to the switches': () async {
          await _inPanel(byHint('Back'));
          screen.panel = Panel.switches;
          screen.hand = null;
        },
        if (there.any((p) => screen.placeOf(p).$2)) ...{
          'back to automatic': () async {
            final who = there.firstWhere((p) => screen.placeOf(p).$2);
            await _inPanel(find.text('Reset to automatic').first);
            screen.tunePlace(who.member!, null);
          },
          'all back to automatic': () async {
            await _inPanel(find.text('Reset all to automatic'));
            screen.resetPlaces();
          },
        },
        if (there.isNotEmpty && dragging == null) ...{
          'move somebody by the keys': () async {
            final who = there.last;
            await _inPanel(_spot(who.member!));
            final (key, by) = tc.draw(
              sampled([
                (LogicalKeyboardKey.arrowLeft, -5),
                (LogicalKeyboardKey.arrowRight, 5),
                (LogicalKeyboardKey.home, -180),
                (LogicalKeyboardKey.end, 180),
              ]),
            );
            await tester.sendKeyEvent(key);
            final to = (screen.placeOf(who).$1 + by).clamp(-90, 90);
            screen.tunePlace(who.member!, to);
            await tester.pumpAndSettle();
          },
        },
      },
      if (dragging != null) ...{
        'drag on': _drag,
        'let somebody go': () async {
          final (finger, _) = dragging!;
          dragging = null;
          await finger.up();
          screen.hand = null;
          await tester.pumpAndSettle();
        },
      },
      'the worker does what it was asked for': _workerDoes,
    };
  }

  Future<void> _pressSwitch({required bool twice}) async {
    if (screen.panel == Panel.closed) await _openPanel();
    final effect = tc.draw(sampled(Effect.values));
    if (twice) {
      await _workerDoes();
      _reach('a second press before the worker has done the first');
    }
    for (var n = twice ? 2 : 1; n > 0; n--) {
      did('  ${effect.name}');
      await _inPanel(find.text(effect.words));
      if (!screen.on.remove(effect)) screen.on.add(effect);
    }
  }

  Future<void> _take() async {
    if (screen.panel == Panel.closed) await _openPanel();
    if (screen.panel != Panel.places) await _openPlaces();
    // Only who is in front can be taken everywhere.
    final who = screen.movable.last.member!;
    await tester.ensureVisible(_spot(who));
    await tester.pumpAndSettle();
    final from = tester.getCenter(_spot(who));
    final finger = await tester.startGesture(from);
    dragging = (finger, from);
    screen.hand = who;
    await _drag();
  }

  /// What chance seldom brings together, at the end of a history.
  Future<void> rare() async {
    if (ended || broken) return;
    await _letAllGo();
    _pressed = false;
    mine = _joined(mine?.place ?? _general);
    _decide();
    did('in voice again');
    if (mine!.mic != Mic.off) {
      did('  it sends before the screen knows');
      _reach('it sends before the screen knows of the join');
      await _tell(tester, 'sending', [_openings, true]);
      // To whoever still listens for the join before.
      if (screen.told?.mine != null) screen.hearSent(_openings, on: true);
      _saidSent = (_openings, true);
      _encoding = true;
    }
    tell();
    await tester.pumpAndSettle();
    compare();
    if (!screen.focused) await _focus();
    did('another way while the key is held');
    _reach('another way while the key is held');
    way = Way.hold;
    _decide();
    tell();
    await tester.pumpAndSettle();
    await tester.sendKeyDownEvent(_talkKey);
    screen.hold('key');
    await tester.pumpAndSettle();
    final next = tc.draw(sampled([Way.speak, Way.always]));
    if (screen.panel == Panel.closed) await _openPanel();
    await _inPanel(find.text(next.words));
    screen.choose(next);
    compare();
    await tester.sendKeyUpEvent(_talkKey);
    await tester.pumpAndSettle();
    compare();
    if (screen.panel != Panel.places) {
      if (screen.noise != Noise.strong) await _chooseNoise(Noise.strong);
      final (first, second) = tc.draw(sampled([(2, 3), (3, 2)]));
      await _noiseIs(first);
      compare();
      // An unrelated switch must neither retry Strong nor end the warning.
      did('press a switch twice');
      await _pressSwitch(twice: true);
      compare();
      for (final (state, other) in [(first, second), (second, first)]) {
        await _retry();
        compare();
        await _noiseIs(state == 2 ? 0 : 1);
        compare();
        await _noiseIs(state);
        compare();
        final choice = state == 2 ? Noise.simple : Noise.none;
        await _chooseNoise(choice);
        compare();
        // A failure still in flight must not disable the next choice.
        await _noiseIs(state);
        compare();
        await _chooseNoise(Noise.strong);
        compare();
        _reach('late failure after ${choice.words}');
        await _noiseIs(other);
        compare();
      }
      await _noiseIs(4);
      compare();
    }
    if (screen.movable.isEmpty) {
      did('somebody comes');
      people[mine!.place] = [Person('Mira', member: _mira)];
      tell();
      await tester.pumpAndSettle();
      compare();
    }
    if (!screen.focused) await _focus();
    if (screen.panel != Panel.places && !screen.placesOffered) {
      did('positional audio on');
      if (screen.panel == Panel.closed) await _openPanel();
      await _inPanel(find.text(Effect.positional.words));
      screen.on.add(Effect.positional);
      await _workerDoes();
      compare();
    }
    did('take somebody and lose the focus');
    await _take();
    await _focus();
    compare();
    await dragging!.$1.up();
    dragging = null;
    await tester.pumpAndSettle();
    did('take somebody without the focus');
    await _take();
    await _drag();
    compare();
    _reach('a drag goes on without the focus');
    did('the chosen microphone goes');
    await _workerDoes(gone: true);
    compare();
    if (screen.showsScreens) await _screensWithApps();
  }

  /// Mira's screen and mine, each with an app.
  Future<void> _screensWithApps() async {
    await _letAllGo();
    if (!screen.focused) await _focus();
    _heard = core.done.length;
    Future<void> next(String what) async {
      did(what);
      while (unheard) {
        hear();
      }
      tell();
      await tester.pumpAndSettle();
      compare();
    }

    // Two screens leave no room for a second list of people.
    people.clear();
    people[mine!.place] = [
      Person('Mira', member: _mira, shares: Shares.offered, appVolume: 60),
    ];
    _share('nobody watches');
    await next('two screens');
    await watch();
    await next('watch');
    _screens((_) => tc.draw(sampled(Shares.values.skip(1).toList())));
    await next('the pictures change');
    await tuneApp();
    await next('another volume');
    await chooseSound();
    await next('an app with my screen, or none');
    for (final (label, app) in [('All apps', ''), ('Game', 'Game')]) {
      await chooseSound(surely: label);
      await next('$label with my screen');
      expect(mine!.shareSound?.$1, app);
      _share(mine!.share, sound: ((app, true),));
      await next('it plays');
      _reach('$label with my screen');
    }
  }

  Future<void> _chooseNoise(Noise choice) async {
    if (screen.panel == Panel.closed) await _openPanel();
    did('  noise suppression: ${choice.words}');
    await _inPanel(find.text(choice.words));
    screen.chooseNoise(choice);
  }

  Future<void> _retry() async {
    final why = screen.failure!;
    did('  try Strong again after ${why.name}');
    final before = _effectCalls;
    await _inPanel(tryStrong);
    _tries++;
    expect(_effectCalls, before, reason: 'retry leaves the wish alone');
    _reach('retry Strong after ${why.name}');
  }

  Future<void> _noiseIs(int state) async {
    did('  the strong noise suppression: $state');
    screen.hearNoise(state);
    await _tell(tester, 'noise', [state]);
    await tester.pumpAndSettle();
  }

  Future<void> _focus() async {
    screen.focused = !screen.focused;
    did('  now ${screen.focused}');
    if (!screen.focused) {
      if (screen.hand != null) _reach('the focus goes during a drag');
      screen.letGo();
      screen.hand = null;
    }
    tester.binding.handleAppLifecycleStateChanged(
      screen.focused ? AppLifecycleState.resumed : AppLifecycleState.inactive,
    );
    await tester.pumpAndSettle();
    // The hand goes on, whoever it still holds.
    if (dragging != null) await _drag();
  }

  Future<void> _workerDoes({bool gone = false}) async {
    inForce = wished;
    final failed = !gone && tc.draw(integers(max: 3)) == 3;
    // None while the call waits for a speaker.
    final channels = failed ? 2 : tc.draw(integers(max: 2));
    final mic = tc.draw(booleans());
    // The one that I chose, which is not connected.
    final missing = gone || !failed && tc.draw(integers(max: 3)) == 3
        ? 'Webcam'
        : null;
    if (missing != null) _reach('chosen microphone gone');
    await _tellDevices(
      tester,
      _devicesOf(
        1,
        inForce,
        channels: channels,
        mic: mic,
        missing: missing ?? '',
        failed: failed,
      ),
    );
    screen.worker = (
      on: {
        for (final e in Effect.values)
          if (inForce[e.bit] == true) e,
      },
      channels: channels,
      microphones: failed ? null : mic,
      missing: missing,
    );
    await tester.pumpAndSettle();
  }

  Future<void> _drag() async {
    final (finger, at) = dragging!;
    final by = tc.draw(sampled([-200.0, -40.0, 25.0, 90.0]));
    final to = at.translate(by, 0);
    await finger.moveTo(to);
    dragging = (finger, to);
    await tester.pumpAndSettle();
    final who = screen.hand;
    // Whom nobody holds any more stays, and nothing is asked.
    if (who == null) return;
    _handAsked(who);
    final spot = tester.getCenter(_spot(who)).dx;
    final me = tester
        .getCenter(
          find.descendant(
            of: find.byType(VoicePlaces),
            matching: find.text('You'),
          ),
        )
        .dx;
    expect(
      spot,
      anyOf(
        closeTo(to.dx, 2),
        // Further out there is no place.
        to.dx < me ? greaterThan(to.dx) : lessThan(to.dx),
      ),
      reason: 'under the hand',
    );
  }

  Finder _button(String label) => find.descendant(
    of: byId('voice:${label.toLowerCase()}'),
    matching: find.byType(IconButton),
  );

  var boxHadKeyboard = false;
  bool get _boxHasKeyboard =>
      FocusManager.instance.primaryFocus?.context
          ?.findAncestorWidgetOfExactType<EditableText>() !=
      null;

  /// One drawn deed of the person, the core or the world.
  Future<void> step() async {
    final shown = screen.told?.mine;
    final other = _chats.keys.firstWhere((c) => c != open);
    Future<void> told(void Function() change) async {
      change();
      // Some of it comes late, together with what follows.
      if (!ended && !broken && tc.draw(booleans())) {
        did('  and the app hears of it');
        tell();
      }
      await tester.pumpAndSettle();
    }

    final deeds = <String, Future<void> Function()>{
      'open the other chat': () async {
        final chat = other;
        if (!wide) await _press(byHint('Conversations'));
        // The list shows the open chat. Another one can be a scroll away,
        // behind the rooms.
        final row = byId(ident('chat', chat));
        await tester.ensureVisible(row);
        await tester.pumpAndSettle();
        await _press(row);
      },
      if (screen.canJoin(open))
        'join here': () async {
          await closePanel();
          await _press(await headerAction(tester, open, 'voice-join'));
          screen.ask('join $open');
        },
      if (wide && screen.canJoin(other))
        if (screen.told!.people.containsKey(other))
          'join in the list': () async {
            await closePanel();
            await pressJoin(tester, ident('voice-place', other));
            screen.close();
            screen.ask('join $other');
          },
      if (shown != null) ...{
        'leave': () async {
          await _press(_button('Leave'));
          screen.letGo();
          screen.ask('leave');
        },
        if (screen.told!.way != Way.hold)
          'switch the microphone': () async {
            final off = shown.mic == Mic.off && !screen.captures;
            await _press(_button(off ? 'Unmute' : 'Mute'));
            screen.switchMic();
          },
        'share or not': () async {
          final on = shown.share != null;
          await _press(
            _button(on ? 'Stop sharing' : 'Share a screen or window'),
          );
          screen.ask(on ? 'stop share' : 'share');
        },
        if (shown.share?.isNotEmpty ?? false) 'choose a sound': chooseSound,
        if (screen.showsScreens && screen.screens.isNotEmpty) ...{
          'watch or not': watch,
          'tune an app': tuneApp,
        },
        'look who is here': look,
        ..._panelDeeds(),
        if (pointer == null && screen.told!.way == Way.hold)
          'press the button': () async {
            await closePanel();
            pointer = await tester.startGesture(
              tester.getCenter(find.textContaining(_talkWords)),
            );
            screen.hold('pointer');
            await tester.pumpAndSettle();
          },
      },
      if (pointer case final finger?)
        'lift the button': () async {
          pointer = null;
          await (tc.draw(booleans()) ? finger.up() : finger.cancel());
          screen.letGo('pointer');
          await tester.pumpAndSettle();
        },
      if (!keyDown) ...{
        'talk key down': () async {
          keyDown = true;
          await tester.sendKeyDownEvent(_talkKey);
          screen.hold('key');
          await tester.pumpAndSettle();
        },
        // Pressed in another window. Flutter only makes up for it here.
        'talk key found down': () async {
          keyDown = true;
          // The only way to a made up key event in a test.
          // ignore: deprecated_member_use
          tester.binding.keyEventManager.handleKeyData(
            KeyData(
              timeStamp: Duration.zero,
              type: KeyEventType.down,
              physical: PhysicalKeyboardKey.f9.usbHidUsage,
              logical: _talkKey.keyId,
              character: null,
              synthesized: true,
            ),
          );
          await tester.pumpAndSettle();
        },
      } else ...{
        'talk key repeats': () async {
          await tester.sendKeyRepeatEvent(_talkKey);
          await tester.pumpAndSettle();
        },
        'talk key up': () async {
          keyDown = false;
          await tester.sendKeyUpEvent(_talkKey);
          screen.letGo('key');
          await tester.pumpAndSettle();
        },
      },
      'focus': _focus,
      'escape': () async {
        // Escape goes to the window in front. Come back to this one first.
        if (!screen.focused) await _focus();
        final closes = screen.held == null && screen.panel != Panel.closed;
        await tester.sendKeyEvent(LogicalKeyboardKey.escape);
        screen.held == null ? screen.close() : screen.letGo();
        await tester.pumpAndSettle();
        if (closes && boxHadKeyboard) {
          expect(_boxHasKeyboard, isTrue, reason: 'one can type again');
        }
      },
      if (screen.failed)
        'try again': () async {
          await _press(find.text('Try again'));
          screen.asked.add('again');
        }
      else if (screen.notice != null)
        'dismiss': () async {
          await _press(find.text('Dismiss'));
          screen.notice = null;
        },
      if (unheard) 'the core hears one': () => told(hear),
      if (unheard)
        'the core hears all': () => told(() {
          while (unheard) {
            hear();
          }
        }),
      if (!ended && !broken) ...{
        'somebody comes, changes or goes': () => told(() {
          final chat = tc.draw(sampled(_chats.keys.toList()));
          final who = tc.draw(
            sampled([
              Person('Mira', member: _mira),
              Person('Jo', member: _jo),
              const Person('9f3a11c0'),
            ]),
          );
          final there = people.putIfAbsent(chat, () => []);
          there.removeWhere((p) => p.name == who.name);
          if (tc.draw(booleans())) {
            there.add(
              who
                  .but(
                    mic: tc.draw(booleans()),
                    muted: tc.draw(booleans()),
                    relayed: tc.draw(booleans()),
                  )
                  .sharing(
                    chat == mine?.place && tc.draw(booleans())
                        ? Shares.offered
                        : null,
                    tc.draw(sampled([null, 60])),
                  ),
            );
          }
          if (there.isEmpty) people.remove(chat);
        }),
        'every link is lost': () => told(people.clear),
        if (mine != null) ...{
          'out and in again at once': () => told(() {
            _pressed = false;
            mine = _joined(mine!.place);
            _decide();
          }),
          'the sound changes': () => told(() {
            final sound = tc.draw(sampled(Sound.values));
            did('  to ${sound.name}');
            _pressed &= sound == Sound.running;
            _now(sound: sound);
            _decide();
          }),
          if (mine!.share != null)
            'the desktop answers or somebody watches': () => told(() {
              final now = tc.draw(
                sampled([null, 'nobody watches', 'Jo watches']),
              );
              did('  $now');
              _share(now);
            }),
          if (mine!.shareSound case (final app, final plays)?)
            'the shared app begins or ends': () => told(() {
              _share(mine!.share, sound: ((app, !plays),));
            }),
          'the pictures change': () => told(() {
            final now = tc.draw(sampled(Shares.values.skip(1).toList()));
            did('  to ${now.name}');
            _screens((p) => p.shares == Shares.offered ? p.shares : now);
          }),
          if (mine!.mic == Mic.opening)
            'the microphone opens': () => told(() => _now(mic: Mic.on)),
          'the core says why': () => told(() {
            final why = tc.draw(sampled(_Notice.values));
            did('  ${why.name}');
            _say(why);
            switch (why) {
              case _Notice.mutedBy:
                _shut(byMe: false);
              case _Notice.micFailed:
                _shut(byMe: false);
                _now(unheard: (tc.draw(sampled(Unheard.values)),));
              case _Notice.shareEnded || _Notice.shareFailed:
                _share(null);
              case _Notice.shareSoundFailed:
                _share(mine?.share, sound: (null,));
              case _Notice.watchEnded:
                _screens((p) => p.shares == Shares.offered ? p.shares : null);
              default:
                mine = null;
            }
            _decide();
          }),
        },
        if (mine != null && _openings > 0)
          // It says so at once, before the first packet and before the core
          // has told that the microphone is open, or that I am in at all.
          'the worker sends or stops': () async {
            final late =
                _openings > 1 && tc.draw(integers(min: 0, max: 3)) == 0;
            final opening = late ? _openings - 1 : _openings;
            final on = tc.draw(booleans());
            if (!late && on && mine!.mic == Mic.off) return;
            did('  opening $opening: $on');
            await _tell(tester, 'sending', [opening, on]);
            if (screen.told?.mine != null) screen.hearSent(opening, on: on);
            if (!late) {
              _encoding = on;
              _saidSent = (opening, on);
            }
            await tester.pumpAndSettle();
          },
        if (screen.told?.mine != null)
          'the strong noise suppression runs or gives up': () =>
              _noiseIs(tc.draw(integers(min: 0, max: 4))),
        if (screen.told?.mine case final here?)
          'somebody speaks or stops': () async {
            final there = [
              for (final p in screen.told!.people[here.place] ?? <Person>[])
                if (tc.draw(booleans())) p.name,
            ];
            await _tell(tester, 'speaking', [
              1,
              [for (final name in there) 'device $name'],
            ]);
            screen.speaking = {...there};
            await tester.pumpAndSettle();
          },
        'the app hears the newest': () => told(tell),
        'voice ends': () async {
          // The call of the core is over, and a press with it.
          mine = null;
          _encoding = false;
          if (tc.draw(booleans())) {
            broken = true;
            core.told.addError('broken');
          } else {
            ended = true;
            unawaited(core.told.close());
          }
          screen.end(broken: broken);
          await tester.pumpAndSettle();
        },
      },
      if (!screen.stopped)
        'the chats stop': () async {
          // Voice goes on, and I must be able to see it and to leave.
          screen.stopped = true;
          core.out.addError('no more');
          await tester.pumpAndSettle();
        },
      // The way to the message box is a click, which closes the panel.
      if (!screen.stopped && screen.panel == Panel.closed) 'type': type,
    };
    // The end of voice matters most while something is held.
    int weight(String name) =>
        name == 'voice ends' && screen.held != null ? 6 : _weights[name] ?? 4;
    // Joined and talking is where most can go wrong, and what ends voice
    // for good ends the history of it too.
    final deed = tc.draw(
      sampled([
        for (final name in deeds.keys)
          for (var n = weight(name); n > 0; n--) name,
      ]),
    );
    did(deed);
    await deeds[deed]!();
  }

  static final _talkWords = RegExp(r'^(Hold to talk|Release to mute)');

  /// Typing goes on while a key or the button is held.
  Future<void> type() async {
    final text = '${typed[open] ?? ''}x';
    await tester.enterText(composer(open), text);
    typed[open] = text;
    await tester.pumpAndSettle();
  }

  Future<void> watch() async {
    final whose = tc.draw(sampled(screen.screens));
    final tile = byId(ident('stream', 'device ${whose.name}'));
    final on = whose.shares != Shares.offered;
    final button = find.descendant(
      of: tile,
      matching: find.text(on ? 'Stop watching' : 'Watch'),
    );
    await tester.ensureVisible(button);
    await _press(button);
    screen.ask(on ? 'stop watching' : 'watch device ${whose.name}');
  }

  /// [surely]: this one, and the list is there.
  Future<void> chooseSound({String? surely}) async {
    core.apps = tc.draw(
      sampled([
        if (surely == null) ...[null, <String>[]],
        ['Game', 'Web of a very long name that no window is wide enough for'],
      ]),
    );
    core.paused = {
      for (final app in core.apps ?? const <String>[])
        if (tc.draw(booleans())) app,
    };
    await tester.ensureVisible(byId('voice:share sound'));
    await tester.pumpAndSettle();
    final offered = find.byType(MenuItemButton);
    core.serverGone = surely == null && tc.draw(integers(min: 0, max: 3)) == 3;
    final waits = core.asksServer = tc.draw(booleans()) ? Completer() : null;
    await _press(byId('voice:share sound'));
    if (waits != null) {
      // One can close it and look again while the server hangs.
      for (var n = 0; n < 2; n++) {
        expect(textsIn(offered), ['No sound']);
        expect(
          find.text('Looking for apps that play a sound…').hitTestable(),
          findsOneWidget,
        );
        await _press(byId('voice:share sound'));
        expect(offered, findsNothing);
        await _press(byId('voice:share sound'));
      }
      waits.complete();
      await tester.pumpAndSettle();
    }
    final apps = core.serverGone ? const <String>[] : core.apps;
    // By the name for the core. All apps have none.
    final choices = <String, String?>{
      'No sound': null,
      if (apps != null && !core.serverGone) 'All apps': '',
      for (final app in apps ?? const <String>[]) app: app,
    };
    expect(textsIn(offered), [
      'No sound',
      if (choices.containsKey('All apps')) 'All apps',
      for (final app in apps ?? const <String>[]) ...[
        app,
        if (!core.paused.contains(app)) ' · playing',
      ],
    ]);
    for (var n = 0; n < offered.evaluate().length; n++) {
      expect(
        tester.getRect(offered.at(n)).right,
        lessThanOrEqualTo(
          tester.view.physicalSize.width / tester.view.devicePixelRatio,
        ),
        reason: 'the list is as narrow as the window',
      );
    }
    final words = switch (apps) {
      _ when core.serverGone => "Lalia can't reach the sound of this computer.",
      null => "This version of Lalia can't share the sound of an app.",
      [] => 'No app plays a sound now. Start it there, then look here again.',
      _ => headphones,
    };
    expect(find.text(words).hitTestable(), findsWidgets);
    expect(
      [
        for (final e in offered.evaluate())
          if (find
              .descendant(
                of: find.byElementPredicate((it) => it == e),
                matching: find.byIcon(Icons.check),
              )
              .evaluate()
              .isNotEmpty)
            textsIn(find.byElementPredicate((it) => it == e)).first,
      ],
      [
        for (final MapEntry(key: label, value: app) in choices.entries)
          if (app == screen.told!.mine!.shareSound?.$1) label,
      ],
      reason: 'the mark at what is chosen',
    );
    final String chosen = surely ?? tc.draw(sampled(choices.keys.toList()));
    await _press(find.widgetWithText(MenuItemButton, chosen));
    screen.ask('sound ${choices[chosen]}');
  }

  Future<void> tuneApp() async {
    final heard = screen.screens.where(
      (p) => p.shares != Shares.offered && p.appVolume != null,
    );
    if (heard.isEmpty) return;
    final whose = tc.draw(sampled(heard.toList()));
    final slider = find.descendant(
      of: byId(ident('stream', 'device ${whose.name}')),
      matching: find.byType(Slider),
    );
    await tester.ensureVisible(slider);
    await tester.pumpAndSettle();
    final at = tc.draw(sampled([0.1, 0.5, 0.9]));
    final box = tester.getRect(slider);
    await tester.tapAt(Offset(box.left + box.width * at, box.center.dy));
    await tester.pumpAndSettle();
    for (final deed in core.done.skip(screen.asked.length).toList()) {
      deed as SetAppVolume;
      expect(deed.percent, closeTo(200 * at, 20), reason: 'where the hand was');
      screen.ask(_words(deed));
    }
  }

  Future<void> look() async {
    await _press(byId('voice:people'));
    expect(menuOn(tester), screen.menu(), reason: 'the menu of people');
    final sliders = find
        .descendant(of: find.byType(VoiceMenu), matching: find.byType(Slider))
        .hitTestable();
    if (sliders.evaluate().isNotEmpty) {
      final slider = sliders.first;
      final at = tc.draw(sampled([0.1, 0.5, 0.9]));
      final box = tester.getRect(slider);
      await tester.tapAt(Offset(box.left + box.width * at, box.center.dy));
      await tester.pumpAndSettle();
      final who = (screen.told!.people[screen.told!.mine!.place]!).firstWhere(
        (p) => p.member != null,
      );
      final deeds = core.done.skip(screen.asked.length);
      final volume = deeds.isEmpty
          ? screen.volumeOf(who.member!)
          : (deeds.last as SetVolume).percent;
      expect(volume, closeTo(200 * at, 20), reason: 'where the hand was');
      expect(
        deeds.map((deed) => (deed as SetVolume).member),
        everyElement(who.member),
      );
      // How many steps the hand made is not the question.
      for (final deed in deeds.toList()) {
        screen.tuneVolume(who.member!, (deed as SetVolume).percent);
      }
      expect(menuOn(tester), screen.menu(), reason: 'the new volume');
    }
    // Closes it by the button, as Escape would let go of the key.
    await _press(byId('voice:people'));
  }

  void compare() {
    expect(tester.takeException(), isNull);
    if (_encoding && screen.told?.mine != null) {
      expect(
        textsIn(byId('voice-status')),
        contains(contains('Listening, not sending')),
        reason: 'capture is visible even before any listener takes sound',
      );
    }
    for (final chat in _chats.keys) {
      expect(store.state.conv(chat).draft, typed[chat] ?? '');
    }
    expect(
      voiceOn(tester, open, wide: wide),
      screen.words(open, wide: wide),
      reason:
          'what is painted, with ${store.state.dialog}, '
          'drawer ${store.state.drawerOpen}, panel ${panelOn(tester)}',
    );
    checkVoiceRooms(tester);
    for (final place in {
      ?screen.told?.mine?.place,
      ...?screen.told?.people.keys,
    }) {
      if (!wide) break;
      final there = screen.inRoom(place);
      expect(
        plain(
          tester
              .widget<Semantics>(byId(ident('voice-place', place)))
              .properties
              .label!,
        ),
        'Voice room ${_chats[place]}, '
        '$there ${there == 1 ? 'person' : 'people'}'
        '${place == screen.told!.mine?.place ? ', you are here' : ''}',
        reason: 'what is read out',
      );
    }
    for (final e in find.text('Join').evaluate()) {
      expect(
        e.findAncestorWidgetOfExactType<Hint>()?.words,
        screen.joining,
        reason: 'each Join says what it does with the microphone',
      );
    }
    expect(panelOn(tester), screen.panelWords(), reason: 'the panel');
    expect(retries, List<Object?>.filled(_tries, null));
    if (screen.told?.mine != null) {
      expect(wished, screen.effects);
      expect(wishedMark, screen.mark);
    }
    if (screen.panel == Panel.places) {
      for (final p in screen.movable) {
        if (p.member == screen.hand) continue;
        expect(
          tester.widget<Semantics>(_spot(p.member!)).properties.value,
          degreesInWords(screen.placeOf(p).$1),
        );
      }
    }
    final shown = [
      for (final p in screen.screens)
        if (p.shares == Shares.playing || p.shares == Shares.stalled)
          ('device ${p.name}', BigInt.one),
    ];
    expect(
      core.staged.open_.values,
      unorderedEquals(shown),
      reason: 'a texture for each picture and no other',
    );
    // Told apart without the words and without the colour too.
    if (screen.told?.mine case final mine?) {
      final off = mine.mic == Mic.off && !screen.captures;
      final sign = screen.told!.way == Way.hold
          ? find.byKey(const ValueKey('voice-sign'))
          : _button(off ? 'Unmute' : 'Mute');
      expect(
        tester
            .widget<Icon>(
              find.descendant(of: sign, matching: find.byType(Icon)),
            )
            .icon,
        switch (mine.mic) {
          _ when screen.captures => Icons.mic_none,
          Mic.off => Icons.mic_off_outlined,
          Mic.opening => Icons.pending_outlined,
          Mic.on => Icons.mic_none,
        },
        reason: 'the sign of the microphone',
      );
    }
    if (mine != null && way == Way.hold && !unheard && screen.held == null) {
      expect(_pressed, isFalse, reason: 'open only while something is held');
    }
    expect(
      core.done.map(_words).toList(),
      screen.asked,
      reason: 'what the core was asked for',
    );
  }

  Future<void> _letAllGo() async {
    if (keyDown) {
      keyDown = false;
      await tester.sendKeyUpEvent(_talkKey);
      screen.letGo('key');
    }
    if (pointer case final finger?) {
      pointer = null;
      await finger.up();
      screen.letGo('pointer');
    }
    if (dragging case (final finger, _)?) {
      dragging = null;
      await finger.up();
      screen.hand = null;
    }
    await tester.pumpAndSettle();
  }

  /// Everybody lets go, and the core does all it was asked for.
  Future<void> settle() async {
    did('let go of all');
    await _letAllGo();
    tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.resumed);
    while (unheard) {
      hear();
    }
    if (!ended && !broken) tell();
    await tester.pumpAndSettle();
    compare();
    did('close');
    final close = store.requestExit();
    await tester.pumpAndSettle();
    expect(await close, isTrue);
    expect(core.done.last, isA<LeaveVoice>(), reason: 'closing leaves');
    await tester.pumpWidget(const SizedBox());
  }
}

String _words(VoiceDeed deed) => switch (deed) {
  JoinVoice(:final chat) => 'join $chat',
  LeaveVoice() => 'leave',
  Talk(:final join) => 'talk $join',
  Hush() => 'hush',
  MuteMic(:final join, :final on) => '${on ? 'mute' : 'unmute'} $join',
  ChooseWay(:final way) => 'way ${way.name}',
  ReadVoiceAgain() => 'again',
  SetVolume(:final member, :final percent) => 'volume $member $percent',
  PlacePerson(:final member, :final degrees) => 'place $member $degrees',
  ResetPlaces() => 'places reset',
  ShareScreen() => 'share',
  StopShare() => 'stop share',
  ShareSound(:final app) => 'sound ${app?.name}',
  SetAppVolume(:final device, :final percent) => 'app $device $percent',
  WatchStream(:final device) => 'watch $device',
  StopWatching() => 'stop watching',
  JoinFilm() || PressFilm() || SignFilm() => fail('There is no film here.'),
};

int get _cases => int.parse(Platform.environment['VOICE_CASES'] ?? '40');

void main() {
  test('only the current press can release a joined microphone', () {
    var state = UiState(clientId: 'voice');
    List<VoiceDeed> send(UiEvent event) {
      final next = step(state, event);
      state = next.state;
      return [
        for (final SendVoice(:deed) in next.effects.whereType<SendVoice>())
          deed,
      ];
    }

    const local = HoldTalk.key('key');
    const button = HoldTalk(17);
    const global = HoldTalk.global(7, 123);
    const up = LetGo((shortcut: 7));
    expect(send(global), isEmpty);
    send(_audio(1, Mic.off));
    final key = send(local).single as Talk;
    expect(key.press.source, HoldSource.key);
    expect(send(button), isEmpty);
    expect(send(const LetGo(17)), isEmpty);
    final lost = send(const WindowFocusChanged(false)).single as Hush;
    expect(lost.press, same(key.press));
    expect(send(local), isEmpty);
    expect(send(TalkShortcut(BigInt.one, 7)), isEmpty);
    final down = send(global).single as Talk;
    expect(down.downUs, 123);
    expect(down.press.source, HoldSource.global);
    expect(down.press.binding, greaterThan(key.press.binding));
    expect(send(const WindowFocusChanged(true)), isEmpty);
    expect(send(const WindowFocusChanged(false)), isEmpty);
    expect(send(const LetGo('key')), isEmpty);
    expect(send(global), isEmpty);
    expect((send(up).single as Hush).press, same(down.press));
    send(const WindowFocusChanged(true));
    expect(send(local), isEmpty);
    final held = send(button).single as Talk;
    expect(held.press.source, HoldSource.button);
    expect(held.press.number, greaterThan(down.press.number));
    expect(send(up), isEmpty);
    expect((send(_audio(2, Mic.off)).single as Hush).press, same(held.press));
    expect(state.globalTalk, isFalse);
    send(TalkShortcut(BigInt.one, 7));
    expect(send(global), isEmpty);
    send(TalkShortcut(BigInt.two, 8));
    expect(send(global), isEmpty);
    final next = send(const HoldTalk.global(8, 456)).single as Talk;
    expect(send(up), isEmpty);
    final stop = send(const ChoosingTalk(true)).single as Hush;
    expect(stop.press, same(next.press));
    expect(stop.press.join, BigInt.two);
    expect(send(button), isEmpty);
    expect(send(local), isEmpty);
    send(TalkShortcut(BigInt.two, 9));
    expect(send(const HoldTalk.global(9, 789)), isEmpty);
    expect(send(const ChoosingTalk(false)), isEmpty);
    expect(send(const HoldTalk.global(9, 789)), isEmpty);
    expect(send(local).single, isA<Talk>());
    expect(send(const DoVoice(LeaveVoice())), [isA<Hush>(), isA<LeaveVoice>()]);
  });

  testWidgets('icons say who talks, is muted, streams and is relayed', (
    tester,
  ) async {
    Rect? name;
    final places = <String, double>{};
    for (var n = 0; n < 16; n++) {
      final heard = n & 1 > 0, muted = n & 2 > 0, streaming = n & 4 > 0;
      final relayed = n & 8 > 0;
      final signs = voiceSigns(
        heard: heard,
        muted: muted,
        streaming: streaming,
        relayed: relayed,
      );
      await tester.pumpWidget(
        MaterialApp(
          home: Scaffold(
            body: Center(
              child: SizedBox(width: 200, child: VoiceRow('Mira', signs)),
            ),
          ),
        ),
      );
      final icons = find.byType(Icon);
      expect(
        [for (final e in icons.evaluate()) (e.widget as Icon).semanticLabel],
        [
          if (relayed) 'Over a relay',
          if (heard && !muted) 'Talking',
          if (muted) 'Muted',
          if (streaming) 'Shares a screen',
        ],
      );
      final where = tester.getRect(find.text('Mira'));
      expect(where, name ??= where, reason: 'the name moved');
      for (final e in icons.evaluate()) {
        final words = (e.widget as Icon).semanticLabel!;
        expect(byHint(words), findsOneWidget);
        final left = tester.getRect(find.byWidget(e.widget)).left;
        expect(left, places.putIfAbsent(words, () => left));
      }
    }
    // They differ without colours too.
    expect(places.values.toSet(), hasLength(4));
  });

  final onLinux = TargetPlatformVariant.only(TargetPlatform.linux);

  testWidgets(
    'the screens show what the core said and ask what was done',
    (tester) async {
      await tester.runAsync(loadFontsForPictures);
      var steps = 0, unshown = 0;
      await checkProperty((tc) async {
        final world = _World(tc, tester, wide: tc.draw(booleans()));
        world.way = tc.draw(sampled(Way.values));
        world.muted = tc.draw(booleans());
        // Alone there is nobody to hear, to turn up or to move.
        if (tc.draw(integers(max: 3)) > 0) {
          world.people[_general] = [
            Person('Mira', member: _mira, muted: tc.draw(booleans())),
          ];
        }
        try {
          await world.start();
          world.compare();
          for (var n = tc.draw(integers(min: 5, max: 40)); n > 0; n--) {
            await world.step();
            steps++;
            world.compare();
            final screen = world.screen;
            if (!screen.showsScreens && screen.screens.isNotEmpty) unshown++;
          }
          await world.rare();
          await world.settle();
        } catch (e, at) {
          debugPrint('FIRST $e\n$at');
          rethrow;
        } finally {
          tester.binding.handleAppLifecycleStateChanged(
            AppLifecycleState.resumed,
          );
          await tester.pumpWidget(const SizedBox());
          tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(
            _runner,
            null,
          );
          // A red run may leave a key down for the next one.
          for (final key in HardwareKeyboard.instance.logicalKeysPressed) {
            await tester.sendKeyUpEvent(key);
          }
        }
      }, testCases: _cases);
      debugPrint('$steps deeds, $_reached');
      expect(_reached.keys.toSet(), {
        'a second press before the worker has done the first',
        'retry Strong after tooSlow',
        'retry Strong after broken',
        'late failure after Simple',
        'late failure after None',
        'the focus goes during a drag',
        'a drag goes on without the focus',
        'another way while the key is held',
        'chosen microphone gone',
        'it sends before the screen knows of the join',
        'All apps with my screen',
        'Game with my screen',
      });
      debugPrint('$steps deeds, $unshown with a screen that cannot be shown');
      expect(unshown, greaterThan(0));
    },
    variant: onLinux,
    timeout: const Timeout(Duration(minutes: 20)),
  );

  testWidgets('join words follow the microphone list', (tester) async {
    final core = StagedVoice();
    final store = await pumpApp(tester, core: core);
    core.out.add(network(_chats));
    core.told.add(viewOf(_nowhere));
    await tester.pumpAndSettle();
    const hold = 'Your microphone is on only while you hold F9.';
    const unknownHold = 'If you have a microphone, hold F9 to talk.';
    expect(byHint('Join voice. $unknownHold'), findsOneWidget);
    expect(store.state.joinFilmWords, unknownHold);

    store.dispatch(SelectChat(_dm));
    const absent = 'No microphone found: you can listen.';
    const effects = [false, true, true, true, true];
    var revision = 0;
    for (final way in Way.values) {
      store.dispatch(_audio(1, Mic.off, way: way));
      await tester.pumpAndSettle();
      final usual = switch (way) {
        Way.hold => hold,
        Way.speak =>
          'You join with your microphone on. It sends when you speak.',
        Way.always =>
          'You join with your microphone on. It sends all the time.',
      };
      final unknown = switch (way) {
        Way.hold => unknownHold,
        Way.speak =>
          'If you have a microphone, it turns on. It sends when you speak.',
        Way.always =>
          'If you have a microphone, it turns on. It sends all the time.',
      };
      for (final (hasMic, words) in [
        (true, usual),
        (null, unknown),
        (false, absent),
      ]) {
        await _tellDevices(
          tester,
          _devicesOf(
            ++revision,
            effects,
            mic: hasMic == true,
            failed: hasMic == null,
          ),
        );
        await tester.pumpAndSettle();
        final join = byHint('Join voice. $words');
        expect(join.hitTestable(), findsOne);
        final opens = way != Way.hold && hasMic != false;
        final icon = opens
            ? Icons.headset_mic_outlined
            : Icons.headset_outlined;
        expect(
          find.descendant(of: join, matching: find.byIcon(icon)),
          findsOne,
        );
        expect(
          store.state.joinFilmWords,
          'You leave the voice of General. $words',
        );
      }
      final before = core.done.length;
      await tester.tap(byHint('Join voice. $absent'));
      await tester.pumpAndSettle();
      expect(core.done.skip(before).map(_words), ['join $_dm']);
      // A headset can be plugged in between calls. The old worker can
      // still send a list before the next frame removes its panel.
      core.told.add(viewOf(_nowhere));
      expect(store.state.voice!.mine, isNull);
      await _tellDevices(tester, _devicesOf(++revision, effects, mic: false));
      await tester.pumpAndSettle();
      expect(byHint('Join voice. $unknownHold'), findsOneWidget);
      expect(store.state.joinFilmWords, unknownHold);
    }
  }, variant: onLinux);

  testWidgets('Space holds only on the talk button', (tester) async {
    final core = StagedVoice();
    final store = await pumpApp(tester, core: core);
    store.dispatch(_audio(1, Mic.off));
    await tester.pumpAndSettle();
    await tester.sendKeyEvent(LogicalKeyboardKey.space);
    expect(core.done, isEmpty);
    await tabTo(tester, 'voice:ptt');
    await tester.sendKeyDownEvent(LogicalKeyboardKey.space);
    await tester.sendKeyRepeatEvent(LogicalKeyboardKey.space);
    expect(core.done.map(_words), ['talk 1']);
    await tester.sendKeyUpEvent(LogicalKeyboardKey.space);
    expect(core.done.map(_words), ['talk 1', 'hush']);
    // Going elsewhere lets go too.
    await tester.sendKeyDownEvent(LogicalKeyboardKey.space);
    await tester.sendKeyEvent(LogicalKeyboardKey.tab);
    await tester.pump();
    expect(core.done.map(_words), ['talk 1', 'hush', 'talk 1', 'hush']);
    await tester.sendKeyUpEvent(LogicalKeyboardKey.space);
    expect(core.done, hasLength(4));
    // The button leaves the screen while it is held. The next join hears me.
    await tabTo(tester, 'voice:ptt');
    await tester.sendKeyDownEvent(LogicalKeyboardKey.space);
    core.told.add(viewOf(_nowhere));
    await tester.pumpAndSettle();
    await tester.sendKeyUpEvent(LogicalKeyboardKey.space);
    store.dispatch(_audio(2, Mic.off));
    await tester.pumpAndSettle();
    core.done.clear();
    await tester.sendKeyDownEvent(_talkKey);
    expect(core.done.map(_words), ['talk 2']);
    await tester.sendKeyUpEvent(_talkKey);
  }, variant: onLinux);

  testWidgets('a core that throws keeps nothing else from being done', (
    tester,
  ) async {
    final store = await pumpApp(tester, core: _Broken(), disposeAtEnd: false);
    store.dispatch(_audio(1, Mic.off));
    await tester.pumpAndSettle();
    await tester.tap(byId('voice:leave'));
    await tester.pumpAndSettle();
    // I may still be there, so the bar stays.
    expect(find.textContaining('did not reach voice'), findsOneWidget);
    expect(byId('voice:leave'), findsOneWidget);
    await tester.tap(find.text('Dismiss'));
    await tester.pumpAndSettle();
    expect(find.textContaining('did not reach voice'), findsNothing);
    // What did not reach the core is not shown as if it had.
    store.dispatch(_audio(1, Mic.off, there: [Person('Mira', member: _mira)]));
    for (final deed in [SetVolume(_mira, 20), PlacePerson(_mira, 90)]) {
      store.dispatch(DoVoice(deed));
      final mira = store.state.voice!.places[_general]!.single;
      expect((mira.volume, mira.place, mira.ownPlace), (100, 0, false));
    }
    // A press and its release say it once, in one place.
    await tester.sendKeyDownEvent(_talkKey);
    await tester.sendKeyUpEvent(_talkKey);
    await tester.pumpAndSettle();
    expect(find.textContaining('did not reach voice'), findsOneWidget);
    await tester.tap(find.text('Dismiss'));
    // The core dies while the key is held. Nothing can be tried again then.
    await tester.sendKeyDownEvent(_talkKey);
    store.dispatch(const DismissVoiceNotice());
    store.dispatch(const VoiceEnded());
    await tester.sendKeyUpEvent(_talkKey);
    await tester.sendKeyEvent(_talkKey);
    await tester.pumpAndSettle();
    expect(find.textContaining('did not reach voice'), findsNothing);
    expect(byId('voice:leave'), findsNothing);
    expect(await store.requestExit(), isTrue);
  }, variant: onLinux);

  const windowsVoice = bool.fromEnvironment('LALIA_WINDOWS_VOICE');
  final Told withMira = (
    mine: null,
    people: {
      _general: [Person('Mira', member: _mira)],
    },
    volumes: const {},
    places: const {},
    notice: null,
    way: Way.speak,
    muted: false,
  );
  testWidgets(
    'only the Windows voice trial offers a call, with rooms if films ship',
    (tester) async {
      const films = windowsVoice && bool.fromEnvironment('LALIA_WINDOWS_FILMS');
      final core = StagedVoice();
      final store = await pumpApp(tester, core: core);
      core.out.add(network(_chats));
      core.told.add(viewOf(withMira));
      await tester.pumpAndSettle();
      expect(store.state.hasSound, windowsVoice);
      expect(store.state.canJoinVoice(_general), windowsVoice);
      expect(store.state.canStartFilmIn(_general), films);
      if (windowsVoice) {
        store.dispatch(_audio(1, Mic.off));
        await tester.pumpAndSettle();
        expect(byId('voice:share a screen or window'), findsOneWidget);
        expect(byId('voice:leave'), findsOneWidget);
        expect(find.byType(VoiceAudio), findsOneWidget);
      }
      core.told.add(viewOf(withMira, hasWorker: false));
      await tester.pumpAndSettle();
      expect(store.state.canJoinVoice(_general), isFalse);
      expect(store.state.canStartFilmIn(_general), isFalse);
      expect(find.byType(VoiceAudio), findsNothing);
      expect(find.textContaining('cannot do voice yet'), findsOneWidget);
    },
    variant: TargetPlatformVariant.only(TargetPlatform.windows),
  );

  const macVoice = bool.fromEnvironment('LALIA_MAC_VOICE');
  const films = macVoice && bool.fromEnvironment('LALIA_MAC_FILMS');
  testWidgets(
    'only the Mac voice trial offers a call, and only with a sound worker',
    (tester) async {
      final core = StagedVoice();
      final store = await pumpApp(tester, core: core);
      core.out.add(network(_chats));
      core.told.add(viewOf(withMira));
      await tester.pumpAndSettle();
      expect(find.text('Mira'), findsWidgets);
      expect(store.state.hasSound, macVoice);
      expect(store.state.canJoinVoice(_general), macVoice);
      expect(store.state.canStartFilmIn(_general), films);
      if (macVoice) {
        final jo = Person('Jo', member: _jo, shares: Shares.offered);
        store.dispatch(_audio(1, Mic.off, there: [jo]));
        await tester.pumpAndSettle();
        expect(byId('voice:leave'), findsOneWidget);
        expect(find.byType(VoiceAudio), findsOneWidget);
        expect(
          byId('voice:share a screen or window'),
          films ? findsOneWidget : findsNothing,
        );
        expect(find.text('Watch'), films ? findsOneWidget : findsNothing);
        if (films) {
          await tester.tap(find.text('Watch'));
          expect(core.done.last, isA<WatchStream>());
          store.dispatch(
            _audio(1, Mic.off, there: [jo.sharing(Shares.playing, 85)]),
          );
          await tester.pumpAndSettle();
          expect(find.text('Stop watching'), findsOneWidget);
          expect(find.text('85 %'), findsOneWidget);
          expect(find.text('Add sound'), findsNothing);
        }
        core.told.add(viewOf(withMira, hasWorker: false));
        await tester.pumpAndSettle();
      }
      expect(store.state.canJoinVoice(_general), isFalse);
      expect(store.state.canStartFilmIn(_general), isFalse);
      expect(find.byType(VoiceAudio), findsNothing);
      expect(find.textContaining('cannot do voice yet'), findsOneWidget);
      expect(find.text('Join'), findsNothing);
      expect(byId(ident('voice-join', _general)), findsNothing);
    },
    variant: TargetPlatformVariant.only(TargetPlatform.macOS),
  );

  testWidgets(
    'a picker failure stays visible until I try again, keeping my draft',
    (tester) async {
      const failure =
          'macOS did not open the dialog for choosing a screen or window. '
          'Try again';
      final notice = VoiceNoticeDto(
        number: BigInt.one,
        kind: VoiceNoticeKindDto.shareFailed,
        reason: failure,
      );
      final core = StagedVoice();
      final store = await pumpApp(tester, core: core);
      core.out.add(network(_chats));
      store.dispatch(_audio(1, Mic.off));
      await tester.pumpAndSettle();
      await tester.enterText(composer(_general), 'unsent');
      await tester.pumpAndSettle();

      final start = byId('voice:share a screen or window');
      final stop = byId('voice:stop sharing');
      await tester.tap(start);
      expect(core.done.last, isA<ShareScreen>());
      store.dispatch(_audio(1, Mic.off, share: ''));
      await tester.pumpAndSettle();
      expect(stop, findsOneWidget);
      expect(start, findsNothing);

      store.dispatch(_audio(1, Mic.off, notice: notice));
      await tester.pumpAndSettle();
      final words = find.text('You are not sharing: $failure.');
      expect(words, findsOneWidget);
      store.dispatch(_audio(1, Mic.off));
      await tester.pump(const Duration(minutes: 1));
      expect(beginningOf(words), findsOneWidget);

      await tester.tap(start);
      store.dispatch(_audio(1, Mic.off, share: 'Jo watches', notice: notice));
      await tester.pumpAndSettle();
      expect(words, findsNothing);
      expect(find.text('You are sharing · Jo watches'), findsOneWidget);
      expect(byId('voice:share sound'), findsNothing);
      await tester.tap(stop);
      expect(core.done.map(_words), ['share', 'share', 'stop share']);
      expect(store.state.conv(_general).draft, 'unsent');
    },
    variant: TargetPlatformVariant.only(TargetPlatform.macOS),
    skip: !films,
  );

  testWidgets('large words leave the buttons in sight', (tester) async {
    addTearDown(tester.platformDispatcher.clearTextScaleFactorTestValue);
    tester.platformDispatcher.textScaleFactorTestValue = 2.2;
    final app = await pumpApp(
      tester,
      core: StagedVoice(),
      size: const Size(800, 480),
    );
    app.dispatch(_audio(1, Mic.off, way: Way.speak, sound: Sound.starting));
    await tester.pumpAndSettle();
    for (final id in ['people', 'unmute', 'leave']) {
      expect(byId('voice:$id').hitTestable(), findsOneWidget, reason: id);
    }
  }, variant: onLinux);

  testWidgets('a volume or place of my own leaves their screen there', (
    tester,
  ) async {
    final app = await pumpApp(tester, core: StagedVoice());
    final jo = Person('Jo', member: _jo, shares: Shares.offered);
    app.dispatch(_audio(1, Mic.off, there: [jo]));
    // Until the core has heard of them, the app shows them by itself.
    for (final deed in [SetVolume(_jo, 20), PlacePerson(_jo, 90)]) {
      app.dispatch(DoVoice(deed));
      await tester.pumpAndSettle();
      expect(find.text('Jo is sharing'), findsOneWidget, reason: '$deed');
    }
  }, variant: onLinux);

  testWidgets('a finger that holds the talk button leaves the bar alone', (
    tester,
  ) async {
    await tester.runAsync(loadFontsForPictures);
    final core = StagedVoice();
    // A low window forces the bar to scroll with either set of fonts.
    final app = await pumpApp(tester, core: core, size: const Size(370, 360));
    core.out.add(network(_chats));
    app.dispatch(
      VoiceTold(
        viewOf((
          mine: (
            join: 1,
            place: _general,
            mic: Mic.off,
            opening: null,
            unheard: Unheard.refused,
            muted: false,
            sound: Sound.starting,
            share: null,
            shareSound: null,
          ),
          people: const {},
          volumes: const {},
          places: const {},
          notice: null,
          way: Way.hold,
          muted: false,
        )),
      ),
    );
    await tester.pumpAndSettle();
    final talk = byId('voice:ptt'), leave = byId('voice:leave');
    final bar = find.ancestor(of: talk, matching: find.byType(Scrollable));
    final room = tester.state<ScrollableState>(bar.first).position;
    expect(room.maxScrollExtent, greaterThan(0), reason: 'it can scroll');
    final before = tester.getRect(talk);
    final finger = await tester.startGesture(tester.getCenter(talk));
    await tester.pumpAndSettle();
    expect(leave.hitTestable(), findsOneWidget, reason: 'while it is held');
    await finger.moveBy(const Offset(0, 60));
    await tester.pumpAndSettle();
    expect(tester.getRect(talk), before, reason: 'the bar stays');
    expect(core.done.last, isA<Talk>(), reason: 'it is held still');
    await tester.tap(leave);
    expect(core.done.last, isA<LeaveVoice>());
    await finger.up();
    await tester.pumpAndSettle();
  }, variant: onLinux);

  testWidgets(
    'coming back to Places keeps the keyboard there until Escape',
    (tester) async {
      final core = StagedVoice();
      final app = await pumpApp(tester, core: core);
      core.out.add(network(_chats));
      final mira = Person('Mira', member: _mira);
      app.dispatch(_audio(1, Mic.off, way: Way.speak, there: [mira]));
      await tester.pumpAndSettle();
      bool typing() => tester
          .widget<TextField>(composer(_general))
          .focusNode!
          .hasPrimaryFocus;
      expect(typing(), isTrue);
      await tester.tap(byHint('Voice settings'));
      await tester.pumpAndSettle();
      await tester.ensureVisible(find.text('Places'));
      await tester.pumpAndSettle();
      await tester.tap(find.text('Places'));
      await tester.pumpAndSettle();
      final spot = byId(ident('voice-spot', _mira));
      await tester.ensureVisible(spot);
      await tester.pumpAndSettle();
      await tester.tap(spot);
      await tester.pumpAndSettle();

      final window = tester.binding.handleAppLifecycleStateChanged;
      window(AppLifecycleState.inactive);
      await tester.pumpAndSettle();
      window(AppLifecycleState.resumed);
      await tester.pumpAndSettle();
      expect(spot, findsOneWidget, reason: 'Places stays open');
      await tester.sendKeyEvent(LogicalKeyboardKey.arrowRight);
      await tester.pumpAndSettle();
      final move = core.done.whereType<PlacePerson>().single;
      expect((move.member, move.degrees), (_mira, 5));

      await tester.sendKeyEvent(LogicalKeyboardKey.escape);
      await tester.pumpAndSettle();
      expect(find.byType(VoicePlaces), findsNothing);
      expect(typing(), isTrue, reason: 'one can type again');
    },
    variant: onLinux,
  );

  testWidgets('a click beside a dialog closes it while I talk', (tester) async {
    final core = StagedVoice();
    final app = await pumpApp(tester, core: core);
    core.out.add(network(_chats));
    app.dispatch(SelectChat(_general));
    app.dispatch(SelectChat(_dm));
    app.dispatch(_audio(1, Mic.off));
    await tester.pumpAndSettle();
    await tester.sendKeyDownEvent(_talkKey);
    Future<void> back() => tester.tapAt(
      const Offset(5, 5),
      kind: PointerDeviceKind.mouse,
      buttons: kBackMouseButton,
    );
    await back();
    expect(app.state.activeChat, _dm);
    expect(app.state.talking, isNotNull);
    app.dispatch(const OpenSettings());
    await tester.pumpAndSettle();
    expect(app.state.dialog, isNotNull);
    await tester.tapAt(const Offset(5, 5));
    await tester.pumpAndSettle();
    expect(app.state.dialog, isNull, reason: 'the click closes');
    expect(app.state.talking, isNotNull, reason: 'the click ends no press');
    // The key ends the press and nothing else.
    app.dispatch(const OpenSettings());
    await tester.pumpAndSettle();
    await tester.sendKeyEvent(LogicalKeyboardKey.escape);
    expect(app.state.talking, isNull, reason: 'Escape ends the press');
    expect(app.state.dialog, isNotNull, reason: 'and nothing else');
    await tester.sendKeyEvent(LogicalKeyboardKey.escape);
    expect(app.state.dialog, isNull, reason: 'then it closes');
    await tester.sendKeyUpEvent(_talkKey);
    await tester.pumpAndSettle();
    await back();
    expect(app.state.activeChat, _general);
    await tester.pumpAndSettle();
  }, variant: onLinux);

  testWidgets('with a key nothing stays open when the window is left', (
    tester,
  ) async {
    final core = StagedVoice();
    final app = await pumpApp(tester, core: core, size: const Size(1280, 800));
    core.out.add(network(_chats));
    void window(AppLifecycleState state) =>
        tester.binding.handleAppLifecycleStateChanged(state);
    addTearDown(() => window(AppLifecycleState.resumed));
    for (final mic in Mic.values) {
      for (final why in [null, if (mic == Mic.off) ...Unheard.values]) {
        app.dispatch(
          VoiceTold(
            viewOf((
              mine: (
                join: 1,
                place: _general,
                mic: mic,
                opening: mic == Mic.off ? null : 1,
                unheard: why,
                muted: why != null,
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
            )),
          ),
        );
        await tester.pumpAndSettle();
        // A click on whatever shows the microphone, then the window is left.
        for (final it in [
          byId('voice:mute'),
          byId('voice:unmute'),
          find.byKey(const ValueKey('voice-sign')),
          byId('voice:ptt'),
        ]) {
          if (it.evaluate().isEmpty) continue;
          await tester.tap(it, warnIfMissed: false);
          await tester.pumpAndSettle();
        }
        final finger = await tester.startGesture(
          tester.getCenter(byId('voice:ptt')),
        );
        await tester.pumpAndSettle();
        expect(core.done.last, isA<Talk>());
        window(AppLifecycleState.inactive);
        await tester.pumpAndSettle();
        expect(core.done.last, isA<Hush>());
        await finger.up();
        window(AppLifecycleState.resumed);
        await tester.pumpAndSettle();
        expect(
          core.done.whereType<Hush>().length,
          core.done.whereType<Talk>().length,
          reason: 'whatever opened it has closed it, in $mic, $why',
        );
      }
    }
  }, variant: onLinux);

  testWidgets('long words leave the buttons where they are', (tester) async {
    await tester.runAsync(loadFontsForPictures);
    final core = StagedVoice();
    final app = await pumpApp(tester, core: core, size: const Size(1280, 800));
    core.out.add(network(_chats));
    final host = tester.platformDispatcher;
    addTearDown(host.clearPlatformBrightnessTestValue);
    for (final (width, brightness) in [
      (1100, Brightness.light),
      (320, Brightness.dark),
    ]) {
      host.platformBrightnessTestValue = brightness;
      tester.view.physicalSize = Size(width.toDouble(), 480);
      for (final (state, words, color) in [
        (VoiceOutgoingDto.alone, 'Nobody else here', Look.standard.text),
        (VoiceOutgoingDto.noConnection, 'No connection', Look.standard.warning),
        (VoiceOutgoingDto.stopped, 'Sound stopped', Look.standard.warning),
        (VoiceOutgoingDto.sending, 'Sending', Look.standard.accent),
      ]) {
        core.told.add(inVoice(_general, outgoing: state));
        await tester.pumpAndSettle();
        final line = find.textContaining(words);
        expect(tester.widget<Text>(line).style?.color, color);
        expect(byId('voice:leave').hitTestable(), findsOneWidget);
        if (color == Look.standard.warning) {
          await tester.runAsync(
            () => picture(tester, 'mic-${state.name}-$width'),
          );
        }
      }
    }
    tester.view.physicalSize = const Size(1280, 800);
    Future<Rect> leave(Sound sound) async {
      app.dispatch(
        VoiceTold(
          viewOf((
            mine: (
              join: 1,
              place: _general,
              mic: Mic.opening,
              opening: 1,
              unheard: null,
              muted: false,
              sound: sound,
              share: null,
              shareSound: null,
            ),
            people: const {},
            volumes: const {},
            places: const {},
            notice: null,
            way: Way.speak,
            muted: false,
          )),
        ),
      );
      await tester.pumpAndSettle();
      return tester.getRect(byId('voice:leave'));
    }

    await leave(Sound.running);
    await _tellDevices(
      tester,
      _devicesOf(1, const [false, true, true, true, true], failed: true),
    );
    final after = await leave(Sound.starting);
    expect(textsIn(byId('voice-status')).single, contains("Can't read"));
    expect(after.left, greaterThan(1280 * .75));
  }, variant: onLinux);

  testWidgets('voice fits at any text size in any window', (tester) async {
    addTearDown(tester.platformDispatcher.clearTextScaleFactorTestValue);
    var run = 0;
    final sentences = <String>{};
    // With [all] the bar says every sentence that it has.
    Future<void> fits(TestCase tc, {bool all = false}) async {
      tester.platformDispatcher.textScaleFactorTestValue =
          tc.draw(integers(min: 8, max: 30)) / 10;
      final store = await pumpApp(
        tester,
        key: run++,
        core: StagedVoice(),
        size: Size(
          tc.draw(integers(min: 320, max: 1600)).toDouble(),
          tc.draw(integers(min: 480, max: 1200)).toDouble(),
        ),
        disposeAtEnd: false,
      );
      try {
        final long = tc.draw(booleans()) ? 'Wilhelmina ' * 6 : 'Mira';
        store.dispatch(
          VoiceTold(
            viewOf(
              (
                mine: all || tc.draw(booleans())
                    ? (
                        join: 1,
                        place: _general,
                        mic: all ? Mic.off : tc.draw(sampled(Mic.values)),
                        opening: 1,
                        unheard: tc.draw(
                          sampled([if (!all) null, ...Unheard.values]),
                        ),
                        muted: tc.draw(booleans()),
                        sound: all
                            ? Sound.starting
                            : tc.draw(sampled(Sound.values)),
                        share: tc.draw(sampled([null, '', '$long watches'])),
                        shareSound: tc.draw(
                          sampled([
                            null,
                            ('', true),
                            ('', false),
                            (long, true),
                            (long, false),
                          ]),
                        ),
                      )
                    : null,
                people: {
                  _general: [
                    for (var n = tc.draw(integers(min: 0, max: 12)); n > 0; n--)
                      Person(
                        '$long $n',
                        member: _mira,
                        mic: true,
                        muted: true,
                        relayed: true,
                        shares: tc.draw(sampled([null, ...Shares.values])),
                        appVolume: tc.draw(sampled([null, 200])),
                      ),
                  ],
                },
                volumes: const {},
                places: const {},
                notice: null,
                way: tc.draw(sampled(Way.values)),
                muted: tc.draw(booleans()),
              ),
              notice: !all && tc.draw(booleans())
                  ? VoiceNoticeDto(
                      number: BigInt.one,
                      kind: VoiceNoticeKindDto.removedBy,
                      name: long,
                    )
                  : null,
            ),
          ),
        );
        await tester.pumpAndSettle();
        checkFit(tester, 'the bar and the list');
        checkVoiceRooms(tester);
        final inRooms = find.descendant(
          of: byId('voice-rooms'),
          matching: find.byType(Text),
        );
        // The lowest windows cut the sidebar off, and the rooms with it.
        if (inRooms.evaluate().isNotEmpty &&
            tester.getRect(byId('voice-rooms')).bottom <=
                tester.getRect(byId('sidebar')).bottom) {
          await Scrollable.ensureVisible(
            tester.element(inRooms.last),
            alignment: 1,
          );
          await tester.pumpAndSettle();
          expect(
            inRooms.last.hitTestable(at: const Alignment(-.99, .999)),
            findsOneWidget,
            reason: 'the rooms scroll to their end',
          );
          checkVoiceRooms(tester);
        }
        void noticed(String when) {
          if (store.state.voiceNotice == null) return;
          final words = find.descendant(
            of: byId('voice-notice'),
            matching: find.byType(Text),
          );
          expect(
            beginningOf(words),
            findsOneWidget,
            reason: 'where a notice begins is in sight $when',
          );
          expect(
            find.text('Dismiss').hitTestable(),
            findsOneWidget,
            reason: 'and so is its button $when',
          );
        }

        noticed('in the bar');
        if (store.state.voice!.mine == null) return;
        expect(byId('voice:leave').hitTestable(), findsOneWidget);
        Future<void> scrollsTo(String id) async {
          final sentence = find.descendant(
            of: byId(id),
            matching: find.byType(Text),
          );
          if (sentence.evaluate().isEmpty) return;
          sentences.add(id);
          // To its first line: it can be higher than the bar, which scrolls
          // from its end.
          await Scrollable.ensureVisible(
            tester.element(sentence),
            alignment: 1,
          );
          await tester.pumpAndSettle();
          expect(
            beginningOf(sentence),
            findsOneWidget,
            reason: 'scrolling brings $id',
          );
        }

        await scrollsTo('voice-unheard');
        await tester.ensureVisible(byId('voice:people'));
        await tester.pumpAndSettle();
        // A bar that is short of room scrolls, so it may be out of sight.
        bool leaves() =>
            byId('voice:leave').hitTestable().evaluate().isNotEmpty;
        var free = leaves();
        await tester.tap(byId('voice:people'));
        await tester.pumpAndSettle();
        checkFit(tester, 'the people');
        noticed('beside the people');
        expect(leaves(), free, reason: 'the people cover no button');
        await tester.tap(byId('voice:people'));
        await tester.pumpAndSettle();
        await tester.ensureVisible(byId('voice:settings'));
        await tester.pumpAndSettle();
        free = leaves();
        await tester.tap(byId('voice:settings'));
        await tester.pumpAndSettle();
        checkFit(tester, 'the voice settings');
        noticed('beside the settings');
        await tester.ensureVisible(find.text('Places'));
        await tester.pumpAndSettle();
        await tester.tap(find.text('Places'));
        await tester.pumpAndSettle();
        checkFit(tester, 'the places');
        expect(leaves(), free, reason: 'the panel covers no button');
        await tester.tap(byId('voice:settings'));
        await tester.pumpAndSettle();
        await _tellDevices(
          tester,
          _devicesOf(
            1,
            const [false, true, true, true, true],
            // None while the call waits for a speaker.
            channels: all || tc.draw(booleans()) ? 0 : 2,
          ),
        );
        await tester.pumpAndSettle();
        await scrollsTo('voice-speaker');
        final audio = byHint('Audio');
        await tester.ensureVisible(audio);
        await tester.pumpAndSettle();
        await tester.tap(audio);
        await tester.pumpAndSettle();
        checkFit(tester, 'the audio');
        noticed('beside the audio');
      } finally {
        await tester.pumpWidget(const SizedBox());
        store.dispose();
      }
    }

    await checkProperty((tc) => fits(tc, all: true), testCases: 1);
    expect(sentences, {'voice-unheard', 'voice-speaker'});
    await checkProperty(fits);
  }, variant: onLinux);

  testWidgets(
    'Audio binds the exact join and list and discards removed routes',
    (t) async {
      final messenger = t.binding.defaultBinaryMessenger;
      final applied = <Object?>[], effects = <Object?>[];
      const allOn = [true, true, true, true, true];
      const atFirst = [false, true, true, true, true];
      const simple = [false, true, true, true, false];
      final older = _devicesOf(1, const [false, true, true, true]);
      const usual = {
        VoiceEffect.noise,
        VoiceEffect.level,
        VoiceEffect.positional,
      };
      expect(AudioDevices.read(older), isNull);
      expect(AudioDevices.read(_devicesOf(1, atFirst))!.effects, {
        ...usual,
        VoiceEffect.strong,
      });
      expect(AudioDevices.read(_devicesOf(1, simple))!.effects, usual);
      List<Object?>? calls = _devicesOf(1, allOn);
      Future<void>? beforeDevices;
      Future<void> Function() beforeAnswer = () async {};
      messenger.setMockMethodCallHandler(_runner, (call) async {
        if (call.method == 'devices') {
          final answer = calls;
          await beforeDevices;
          return answer;
        }
        if (call.method == 'signs') return null;
        if (call.method == 'effects') {
          effects.add(call.arguments);
          return null;
        }
        expect(call.method, 'applyAudio');
        applied.add(call.arguments);
        await beforeAnswer();
        return true;
      });
      addTearDown(() => messenger.setMockMethodCallHandler(_runner, null));
      Future<void> update(List<Object?> list) async {
        await _tellDevices(t, list);
        await t.pumpAndSettle();
      }

      Future<void> press(String text) async {
        final item = text == 'Audio' ? byHint(text) : find.text(text);
        await t.ensureVisible(item);
        await t.pumpAndSettle();
        await t.tap(item);
        await t.pumpAndSettle();
      }

      final store = await pumpApp(
        t,
        core: StagedVoice(),
        size: const Size(370, 720),
      );
      store.dispatch(_audio(1, Mic.on));
      await t.pumpAndSettle();
      await press('Audio');
      final headset = find.text('Headset · USB');
      await t.ensureVisible(headset);
      await t.pumpAndSettle();
      final stale = await t.startGesture(t.getCenter(headset));
      await update(_devicesOf(2, allOn));
      await stale.up();
      await t.pumpAndSettle();
      await press('Desk mic');
      await update(_devicesOf(3, allOn, mic: false));
      await update(_devicesOf(1, allOn));
      expect(find.text('Desk mic'), findsNothing);
      await press('Apply and mute');
      expect(applied, isEmpty);
      await press('Headset · USB');
      // Another switch in force is no other list, and the choice stays.
      await update(_devicesOf(3, simple, mic: false));
      expect(find.text('Hold to talk (F9)').hitTestable(), findsOneWidget);
      expect(byHint('Leave').hitTestable(), findsOneWidget);
      await press('Apply and mute');
      expect(applied, [
        [1, 3, 8, 0xffffffff],
      ]);
      expect(find.text('Hold to talk (F9)'), findsOneWidget);
      expect(byHint('Leave'), findsOneWidget);
      expect(find.textContaining('Listening'), findsOneWidget);
      store.dispatch(_audio(1, Mic.off));
      await update(_devicesOf(4, allOn, output: 8));
      await press('Audio');
      await press('Speakers');
      await t.sendKeyEvent(LogicalKeyboardKey.escape);
      await t.pumpAndSettle();
      expect(find.text('Apply and mute'), findsNothing);
      await press('Audio');
      Future<void> records(String name) async {
        await _tell(t, 'microphone', [name]);
        await t.pumpAndSettle();
      }

      // The first one is no surprise, and neither is one that I choose.
      await records('Webcam');
      expect(find.textContaining('Now using'), findsNothing);
      await press('Desk mic');
      // The new list may overtake the answer.
      beforeAnswer = () =>
          _tellDevices(t, _devicesOf(5, allOn, output: 8, fallback: true));
      await press('Apply and mute');
      expect(applied.last, [1, 4, 8, 7]);
      await records('Desk mic');
      expect(find.textContaining('Now using'), findsNothing);
      await records('Webcam');
      expect(find.text('Now using Webcam.'), findsOneWidget);
      expect(find.text('Apply and mute'), findsNothing);
      expect(
        find.textContaining(
          'Selected device unavailable, using system default',
        ),
        findsOneWidget,
      );
      expect(find.textContaining('· Hold F9 to talk'), findsOneWidget);
      // The next join asks for the devices again.
      calls = [
        6,
        1,
        0xffffffff,
        0xffffffff,
        allOn,
        2,
        false,
        [],
        [],
        true,
        false,
      ];
      store.dispatch(
        SetNoiseChoice(store.state.channelScope, NoiseChoice.none),
      );
      await t.pumpAndSettle();
      store.dispatch(_audio(2, Mic.off));
      await t.pumpAndSettle();
      expect(find.textContaining("Can't read audio devices"), findsOneWidget);
      expect(find.textContaining('using system default'), findsNothing);
      expect(byHint('Audio'), findsNothing);
      expect(applied, hasLength(2));
      // A switch acts at once, and the next join hears of it too.
      const noiseOff = [false, false, true, true, true];
      expect(effects, [atFirst, noiseOff, noiseOff]);
      // What came by itself is newer than the answer to a question.
      final asked = Completer<void>();
      beforeDevices = asked.future;
      calls = _devicesOf(6, allOn);
      store.dispatch(_audio(3, Mic.off));
      await t.pump();
      await update(_devicesOf(6, noiseOff));
      asked.complete();
      await t.pumpAndSettle();
      await t.tap(byHint('Voice settings'));
      await t.pumpAndSettle();
      expect(panelOn(t), contains('None chosen'));
      // Unlike the noise choice, the switch shows which answer won.
      expect(panelOn(t), contains('${Effect.echo.words} off'));
      // A notice above and the Hold status below can arrive together.
      // Keep the open menu through both changes in the same frame.
      store.dispatch(const DismissVoiceNotice());
      store.dispatch(_audio(3, Mic.on, way: Way.speak));
      await t.pumpAndSettle();
      expect(find.text('Dismiss'), findsNothing);
      expect(panelOn(t), contains('When I speak chosen'));
      store.dispatch(
        _audio(
          3,
          Mic.off,
          notice: VoiceNoticeDto(
            number: BigInt.one,
            kind: VoiceNoticeKindDto.mutedBy,
            name: 'Mira',
          ),
        ),
      );
      await t.pumpAndSettle();
      expect(find.text('Dismiss'), findsOneWidget);
      expect(panelOn(t), contains('Change key'));
      store.dispatch(const DismissVoiceNotice());
      // Another device mutes only where the microphone waits for a press.
      await t.tap(byHint('Voice settings'));
      store.dispatch(_audio(3, Mic.on, way: Way.speak));
      await t.pumpAndSettle();
      await press('Audio');
      expect(find.text('Apply'), findsOneWidget);
      expect(find.text('Apply and mute'), findsNothing);
      await press('Cancel');
      // The way out of the words about a missing one: it shows as chosen, and
      // another one can be chosen.
      calls = _devicesOf(7, allOn, missing: 'Webcam');
      await update(calls);
      await press('Audio');
      bool chosen(String name) => t
          .widget<ChoiceChip>(
            find.ancestor(
              of: find.text(name),
              matching: find.byType(ChoiceChip),
            ),
          )
          .selected;
      expect(chosen('Webcam · Not connected'), isTrue);
      await press('Desk mic');
      await press('Apply');
      expect(applied.last, [1, 7, 0xffffffff, 7]);
      // The same for a speaker, and the way back to the system's own.
      calls = _devicesOf(8, allOn, goneOutput: 'Dock', fallback: true);
      await update(calls);
      await press('Audio');
      expect(chosen('Dock · Not connected'), isTrue);
      await t.ensureVisible(find.text('System default').first);
      await t.pumpAndSettle();
      await t.tap(find.text('System default').first);
      await t.pumpAndSettle();
      await press('Apply');
      expect(applied.last, [1, 8, 0xffffffff, 0xffffffff]);
      // Even if the last device list says Strong, a new join must never
      // ask for it when the saved choice is Simple.
      store.dispatch(
        SetNoiseChoice(store.state.channelScope, NoiseChoice.simple),
      );
      await t.pumpAndSettle();
      expect(effects.last, simple);
      effects.clear();
      store.dispatch(_audio(4, Mic.off));
      await t.pumpAndSettle();
      expect(effects, [simple]);
    },
    variant: TargetPlatformVariant.only(TargetPlatform.linux),
  );
}
