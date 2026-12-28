import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:hegeltest/hegeltest.dart' show booleans;
import 'package:lalia/core/protocol.dart' show Row;
import 'package:lalia/core/voice.dart';
import 'package:lalia/ui/ident.dart';
import 'package:lalia/ui/model.dart';

import 'app.dart';
import 'note_gestures.dart' show noteInCall;
import 'screen_devices.dart';
import 'screen_world.dart';
import 'voice.dart' show viewOf;
import 'voice_calls.dart';
import 'voice_model.dart' as told;
import 'voice_on.dart';
import 'voice_worker.dart';

const _key = LogicalKeyboardKey.f9;

/// All that people do in voice. Their microphones hear something as soon as
/// they are open.
class VoiceGestures extends ScreenFeature {
  VoiceGestures(this.workers) {
    workers.opened.listen(hear);
  }
  final VoiceWorkers workers;
  var _tries = 0;

  /// One feature serves all histories of a run.
  final _calls = Expando<Calls>();

  /// The key is down, whatever has ended the press since.
  final _down = <Device>{};

  Calls calls(World w) => _calls[w] ??= Calls([
    for (final d in [w.window, w.other])
      Caller(
        d.held.person,
        d.core.inner.opened.memberIdHex,
        d.core.inner.opened.deviceIdHex,
        d.held,
        {},
      ),
  ]);
  Caller caller(Device d) =>
      calls(d.world).callers[d == d.world.window ? 0 : 1];
  Caller _peer(Device d) => calls(d.world).callers[d == d.world.window ? 1 : 0];

  /// Both devices are here and belong to two people.
  bool _together(World w, Device d) {
    final me = caller(d), other = _peer(d);
    return w.linked &&
        me.place != null &&
        me.place == other.place &&
        me.member != other.member;
  }

  bool _in(World w, Device d) => caller(d).place != null;

  @override
  Future<void> begin(World w, Device d) async {
    // A history that ended in a press leaves its key down.
    if (HardwareKeyboard.instance.isLogicalKeyPressed(_key)) {
      await w.tester.sendKeyUpEvent(_key);
    }
  }

  /// Two people in one voice chat, and one has moved the other: the draws alone
  /// can miss that for a whole run. So a history that wants what comes after it
  /// can begin there.
  @override
  Future<void> opened(World w) async {
    for (final d in [w.window, w.other]) {
      if (!w.two ||
          !_move.leadsTo.any((name) => w.wants(d, name)) ||
          !w.tc.draw(booleans())) {
        continue;
      }
      await w.act(_join, d);
      await w.act(_joinThem, w.across(d));
      await w.act(_move, d);
      return;
    }
  }

  @override
  List<String>? words(Device d, Row row) => null;

  void _settle(World w) => (calls(w)..linked = w.linked).settle();

  @override
  void away(Device d) => calls(d.world).hush(caller(d));

  /// The hand stays on the talk key, but nobody hears me any more.
  @override
  bool escapes(Device d) {
    if (caller(d).screen.held == null) return false;
    calls(d.world).hush(caller(d));
    return true;
  }

  /// Also of an app that died.
  @override
  void restarted(Device d) {
    caller(d).restarted();
    _settle(d.world);
  }

  static List<String> _facts(VoiceView v) => [
    'the next join: ${v.way.name}${v.muted ? ', muted' : ''}',
    if (v.mine case final m?)
      'I am in ${v.place ?? v.film}: ${m.mic.name}, ${m.sound.name}'
          '${m.muted ? ', muted' : ''}',
    for (final MapEntry(:key, :value) in <Object, List<VoicePersonDto>>{
      ...v.places,
      ...v.films,
    }.entries)
      for (final p in value)
        '${p.name} is in $key: mic ${p.mic ? 'open' : 'closed'}'
            '${p.muted ? ', muted' : ''}, at ${p.place}'
            '${p.ownPlace ? ' by hand' : ''}'
            '${p.sign == null ? '' : ', ${p.sign!.name}'}',
  ];

  @override
  String heard(Device d) => _told(d).join('; ');

  List<String> _told(Device d) =>
      _facts(viewOf(calls(d.world).told(caller(d))));

  /// Only what comes over the link or from the worker.
  @override
  String? awaits(Device d) {
    _settle(d.world);
    final want = _told(d);
    final voice = d.core.newestVoice;
    if (voice == null) return 'the first word about voice';
    final have = _facts(voice);
    return have.join('; ') == want.join('; ')
        ? null
        : 'voice to be $want, it is $have';
  }

  @override
  Map<String, Object?> shown(Device d) => {
    'voice': _facts(d.store.state.voice!),
    'voice says': d.store.state.voiceNotice,
    'Strong gave up': d.store.state.noiseGaveUp?.name,
    if (d is Windowed) 'retries of Strong': workers.retries,
    'switched off': {
      for (final e in d.store.state.channelPrefs.effectsOff) e.name,
    },
    if (d is Windowed && !d.covered)
      'voice on the screen': voiceOn(d.tester, d.chat, wide: true),
    if (d is Windowed && caller(d).place != null)
      'the worker was asked for': workers.effects,
  };

  @override
  Map<String, Object?> expected(Device d) {
    final me = caller(d);
    // The names of the chats are no business of voice.
    for (final chat in d.chats) {
      me.screen.chats[chat] = plain(d.store.state.labelName(chat));
    }
    final all = calls(d.world);
    // No packets in these histories. Only the real node knows whether
    // it woke a second after opening. The call model knows the reason.
    final outgoing = d.core.newestVoice?.mine?.outgoing;
    final stalled =
        me.open &&
        me.way != told.Way.speak &&
        (outgoing == VoiceOutgoingDto.alone ||
            outgoing == VoiceOutgoingDto.stopped);
    me.screen.chats.removeWhere((place, _) => told.isFilm(place));
    for (final MapEntry(key: place, value: film) in all.films.entries) {
      if (all.knows(me, place)) me.screen.chats[place] = film.name;
    }
    return {
      'voice': _told(d),
      'voice says': me.screen.notice,
      'Strong gave up': me.screen.failure?.name,
      if (d is Windowed)
        'retries of Strong': List<Object?>.filled(_tries, null),
      'switched off': {
        for (final e in told.Effect.values)
          if (!me.screen.on.contains(e)) e.name,
        if (me.screen.noise == told.Noise.none) 'noise',
        if (me.screen.noise == told.Noise.simple) 'strong',
      },
      if (d is Windowed && !d.covered)
        'voice on the screen': me.screen.words(
          d.chat,
          wide: true,
          header: d.held.title == null,
          stalled: stalled,
          filmNamed: told.isFilm(me.place) && !d.held.showsFilm,
        ),
      if (d is Windowed && me.place != null)
        'the worker was asked for': me.screen.effects,
    };
  }

  @override
  List<Gesture<Object?>> get gestures => [
    _join,
    _joinThem,
    _leave,
    _stays,
    _hold,
    _letGo,
    _choose,
    _mute,
    _sound,
    _fail,
    _other,
    _switch,
    _noise,
    _move,
    _back,
    _allBack,
  ];

  static const _inVoice = {
    'leave voice',
    'choose a way to talk',
    'hold the talk key',
    'mute or unmute',
    'start or stop to speak',
    'the microphone goes away',
    'the system takes a microphone',
    'switch an effect',
    'choose noise suppression',
    'join elsewhere after a restart',
  };

  late final _join = Gesture<String>(
    'join voice',
    // It draws the list anew that an open menu of a chat belongs to.
    arrives: true,
    leadsTo: const {..._inVoice, 'join voice where the other is', noteInCall},
    when: (w, d) => caller(d).place != d.chat && !d.held.archived(d.chat),
    window: (d, chat) async =>
        d.tap(await headerAction(d.tester, chat, 'voice-join')),
    headless: (d, chat) => d.store.dispatch(DoVoice(JoinVoice(chat))),
    deed: (w, d, press) async {
      w.note('${d.name}: join voice in ${d.chat}');
      await press(d.chat);
      calls(w).join(caller(d), d.chat, w.now);
      await w.quiet();
    },
  );

  /// From the list at the side, whatever chat is open.
  late final _joinThem = Gesture<String>(
    'join voice where the other is',
    leadsTo: const {..._inVoice, _moveName},
    when: (w, d) {
      final there = _peer(d).place;
      return w.linked &&
          there != null &&
          !told.isFilm(there) &&
          !d.held.archived(there) &&
          there != caller(d).place;
    },
    window: (d, chat) => d.tap(
      find.descendant(
        of: byId(ident('voice-place', chat)),
        matching: find.text('Join'),
      ),
    ),
    headless: (d, chat) => d.store.dispatch(DoVoice(JoinVoice(chat))),
    deed: (w, d, press) async {
      final there = _peer(d).place!;
      w.note('${d.name}: join voice where the other is');
      await press(there);
      calls(w).join(caller(d), there, w.now);
      await w.quiet();
      await w.stage(d, const {_backName, _allBackName}, _moveName);
    },
  );

  late final _leave = Gesture<void>(
    'leave voice',
    when: _in,
    window: (d, _) => d.tap(find.byTooltip('Leave')),
    headless: (d, _) => d.store.dispatch(const DoVoice(LeaveVoice())),
    deed: (w, d, press) async {
      w.note('${d.name}: leave voice');
      await press(null);
      calls(w).leave(caller(d));
      await w.quiet();
    },
  );

  /// The way to talk is one choice for every chat. That and my own mute stay
  /// until I change them.
  late final _stays = Gesture<String>(
    'join elsewhere after a restart',
    when: _in,
    window: (d, chat) => _join.window(d, chat),
    headless: (d, chat) => _join.headless!(d, chat),
    deed: (w, d, press) async {
      final me = caller(d), before = me.place!;
      final way = w.pick(const [told.Way.hold, told.Way.always]);
      Future<void> mute({required bool on}) async {
        await _mute.press(d, on);
        calls(w).mute(me, on: on);
        await w.quiet();
      }

      w.note('${d.name}: talk by "${way.words}", leave, start again');
      await _choose.press(d, way);
      calls(w).choose(me, way);
      await w.quiet();
      if (way == told.Way.always) {
        w.note('  muted');
        if (!me.open) await mute(on: false);
        await mute(on: true);
      }
      await _leave.press(d, null);
      calls(w).leave(me);
      await w.quiet();
      await w.restart(d);
      // The open channel can be archived by now, and nobody joins there.
      if (d.chat == before || d.held.archived(d.chat)) {
        final other = w.chats.firstWhere((c) => c != before);
        await d.open(other, beside: false);
        await w.quiet();
      }
      w.note('  and join voice in ${d.chat}');
      await press(d.chat);
      calls(w).join(me, d.chat, w.now);
      await w.quiet();
      expect(me.open, isFalse);
      w.compare();
      if (way == told.Way.always) await mute(on: false);
    },
  );

  late final _hold = Gesture<void>(
    'hold the talk key',
    leadsTo: const {'let go of the talk key'},
    when: (w, d) => _in(w, d) && !_down.contains(d),
    window: (d, _) => d.tester.sendKeyDownEvent(_key),
    headless: (d, _) => d.store.dispatch(const HoldTalk('key')),
    deed: (w, d, press) async {
      w.note('${d.name}: hold the talk key');
      _down.add(d);
      await press(null);
      calls(w).talk(caller(d));
      await w.quiet();
    },
  );

  late final _letGo = Gesture<void>(
    'let go of the talk key',
    when: (w, d) => _down.contains(d),
    window: (d, _) => d.tester.sendKeyUpEvent(_key),
    headless: (d, _) => d.store.dispatch(const LetGo('key')),
    deed: (w, d, press) async {
      w.note('${d.name}: let go of the talk key');
      _down.remove(d);
      await press(null);
      calls(w).hush(caller(d));
      await w.quiet();
    },
  );

  /// Also with the talk key down, which ends the press.
  late final _choose = Gesture<told.Way>(
    'choose a way to talk',
    leadsTo: const {'hold the talk key'},
    when: (w, d) => d is Headless || _in(w, d),
    window: (d, way) => _inPanel(d, () => d.tap(find.text(way.words))),
    headless: (d, way) =>
        d.store.dispatch(DoVoice(ChooseWay(VoiceWayDto.values[way.index]))),
    deed: (w, d, press) async {
      final way =
          w.wanted.contains('hold the talk key ${d.name}') &&
              w.tc.draw(booleans())
          ? told.Way.hold
          : w.pick(told.Way.values);
      w.note('${d.name}: talk by "${way.words}"');
      await press(way);
      calls(w).choose(caller(d), way);
      await w.quiet();
    },
  );

  late final _mute = Gesture<bool>(
    'mute or unmute',
    when: (w, d) => _in(w, d) && caller(d).way != told.Way.hold,
    window: (d, on) => d.tap(byId('voice:${on ? 'mute' : 'unmute'}')),
    headless: (d, on) => d.store.dispatch(
      DoVoice(MuteMic(d.store.state.voice!.mine!.join, on: on)),
    ),
    deed: (w, d, press) async {
      final on = caller(d).open;
      w.note('${d.name}: ${on ? 'mute' : 'unmute'}');
      await press(on);
      calls(w).mute(caller(d), on: on);
      await w.quiet();
    },
  );

  /// The worker encodes or pauses. No packet has gone to a listener.
  late final _sound = Gesture<bool>(
    'start or stop to speak',
    when: (w, d) => caller(d).open,
    window: (d, on) => workers.say('sending', [
      d.store.state.voice!.mine!.opening!.toInt(),
      on,
    ]),
    headless: (d, _) => d.store.dispatch(
      VoiceCapture(d.store.state.voice!.mine!.opening!.toInt()),
    ),
    deed: (w, d, press) async {
      final on = caller(d).screen.sent?.$2 != true;
      w.note('${d.name}: ${on ? 'speaks' : 'is silent'}');
      await press(on);
      calls(w).speak(caller(d), on: on);
      await w.quiet();
    },
  );

  void _loseMic(Device d, int why) => workers.fail(
    d.core.inner.opened.sessionId,
    d.store.state.voice!.mine!.join,
    why,
  );

  /// With no other one to take its place.
  late final _fail = Gesture<int>(
    'the microphone goes away',
    when: (w, d) => caller(d).open,
    window: (d, why) async => _loseMic(d, why),
    headless: _loseMic,
    deed: (w, d, press) async {
      final (word, why) = w.pick(const [
        (0, told.Unheard.failed),
        (3, told.Unheard.noMicrophone),
        (4, told.Unheard.refused),
      ]);
      w.note('${d.name}: the microphone goes away, ${why.name}');
      await press(word);
      calls(w).fail(caller(d), why);
      await w.quiet();
    },
  );

  /// As when a headset is pulled out and the computer has another one.
  late final _other = Gesture<String>(
    'the system takes a microphone',
    when: (w, d) => caller(d).open,
    window: (d, name) => workers.say('microphone', [name]),
    headless: (d, name) {
      final now = caller(d).microphone;
      if (now != null && now != name) d.store.dispatch(MicrophoneMoved(name));
    },
    deed: (w, d, press) async {
      final name = w.pick(const ['Headset', 'Webcam']);
      w.note('${d.name}: the microphone is $name');
      await press(name);
      calls(w).use(caller(d), name);
      await w.quiet();
    },
  );

  /// Opens the voice settings, does [what] there and closes them.
  static Future<void> _inPanel(
    Windowed d,
    Future<void> Function() what, {
    bool places = false,
  }) async {
    await d.tap(find.byTooltip('Voice settings'));
    if (places) await _tapSetting(d, find.text('Places'));
    await what();
    await d.tester.pumpAndSettle();
    await d.tap(find.byTooltip('Voice settings'));
  }

  static Future<void> _tapSetting(Windowed d, Finder what) async {
    await d.tester.ensureVisible(what);
    await d.tester.pumpAndSettle();
    await d.tap(what);
  }

  late final _switch = Gesture<told.Effect>(
    'switch an effect',
    when: (w, d) => d is Headless || _in(w, d),
    window: (d, effect) =>
        _inPanel(d, () => _tapSetting(d, find.text(effect.words))),
    headless: (d, effect) {
      final s = d.store.state, e = VoiceEffect.values.byName(effect.name);
      d.store.dispatch(
        SetVoiceEffect(
          s.channelScope,
          e,
          s.channelPrefs.effectsOff.contains(e),
        ),
      );
    },
    deed: (w, d, press) async {
      // Without this one nobody can be moved in the window.
      final effect = !_hasPlaces(d) && w.tc.draw(booleans())
          ? told.Effect.positional
          : w.pick(told.Effect.values);
      final on = caller(d).screen.on;
      final off = on.contains(effect);
      w.note('${d.name}: ${effect.words} ${off ? 'off' : 'on'}');
      await press(effect);
      off ? on.remove(effect) : on.add(effect);
      await w.quiet();
    },
  );

  late final _noise = Gesture<told.Noise>(
    'choose noise suppression',
    when: _in,
    window: (d, choice) =>
        _inPanel(d, () => _tapSetting(d, find.text(choice.words))),
    headless: (d, choice) => d.store.dispatch(
      SetNoiseChoice(
        d.store.state.channelScope,
        NoiseChoice.values.byName(choice.name),
      ),
    ),
    deed: (w, d, press) async {
      final screen = caller(d).screen;
      Future<void> choose(told.Noise choice) async {
        if (choice == screen.noise) return;
        w.note('${d.name}: noise suppression ${choice.words}');
        await press(choice);
        screen.chooseNoise(choice);
        await w.quiet();
        w.compare();
      }

      Future<void> gaveUp(NoiseGaveUp why) async {
        w.note('${d.name}: Strong gave up, ${why.name}');
        final state = why == NoiseGaveUp.tooSlow ? 2 : 3;
        if (d is Windowed) {
          await workers.say('noise', [state]);
        } else {
          d.store.dispatch(NoiseTold(why));
        }
        screen.hearNoise(state);
        await w.quiet();
        w.compare();
      }

      await choose(told.Noise.strong);
      final first = w.pick(NoiseGaveUp.values);
      await gaveUp(first);
      if (d is Windowed) {
        w.note('${d.name}: try Strong again');
        await _inPanel(d, () => _tapSetting(d, tryStrong));
        _tries++;
        await w.quiet();
        w.compare();
      }
      await gaveUp(NoiseGaveUp.values.firstWhere((why) => why != first));
      await choose(told.Noise.simple);
      await gaveUp(first);
      await choose(told.Noise.strong);
      await choose(told.Noise.none);
      await gaveUp(first);
      await choose(w.pick(told.Noise.values));
    },
  );

  static const _moveName = 'move a person';

  /// To one end by the hand, and from there perhaps back a little by a key.
  late final _move = Gesture<(String, bool left, bool back)>(
    _moveName,
    leadsTo: const {_backName, _allBackName},
    when: (w, d) => _together(w, d) && _hasPlaces(d),
    window: (d, on) {
      final (member, left, back) = on;
      return _inPanel(d, places: true, () async {
        final spot = byId(ident('voice-spot', member));
        await d.tester.drag(spot, Offset(left ? -600 : 600, 0));
        await d.tester.pumpAndSettle();
        if (!back) return;
        await d.tap(spot);
        await d.tester.sendKeyEvent(
          left ? LogicalKeyboardKey.arrowRight : LogicalKeyboardKey.arrowLeft,
        );
      });
    },
    headless: (d, on) {
      final (member, left, back) = on;
      void to(int degrees) => d.store.dispatch(
        DoVoice(PlacePerson(member, left ? -degrees : degrees)),
      );
      to(90);
      if (back) to(85);
    },
    deed: (w, d, press) async {
      final me = caller(d), other = _peer(d);
      final left = w.tc.draw(booleans()), back = w.tc.draw(booleans());
      final degrees = (left ? -1 : 1) * (back ? 85 : 90);
      w.note('${d.name}: move ${other.name} to $degrees degrees');
      await press((other.member, left, back));
      me.own[other.member] = degrees;
      await w.quiet();
      for (final back in const [_backName, _allBackName]) {
        await w.stage(d, {back}, back);
      }
    },
  );

  /// The window offers them only while they can be heard.
  bool _hasPlaces(Device d) =>
      d is Headless || caller(d).screen.on.contains(told.Effect.positional);

  bool _moved(World w, Device d) =>
      _together(w, d) &&
      _hasPlaces(d) &&
      caller(d).own.containsKey(_peer(d).member);

  static const _backName = 'reset a place';
  late final _back = Gesture<String>(
    _backName,
    when: _moved,
    window: (d, _) =>
        _inPanel(d, places: true, () => d.tap(find.text('Reset to automatic'))),
    headless: (d, member) =>
        d.store.dispatch(DoVoice(PlacePerson(member, null))),
    deed: (w, d, press) async {
      final other = _peer(d);
      w.note('${d.name}: ${other.name} back to the automatic place');
      await press(other.member);
      caller(d).own.remove(other.member);
      await w.quiet();
    },
  );

  static const _allBackName = 'reset all places';
  late final _allBack = Gesture<void>(
    _allBackName,
    when: _moved,
    window: (d, _) => _inPanel(
      d,
      places: true,
      () => d.tap(find.text('Reset all to automatic')),
    ),
    headless: (d, _) => d.store.dispatch(const DoVoice(ResetPlaces())),
    deed: (w, d, press) async {
      w.note('${d.name}: everybody back to the automatic places');
      await press(null);
      caller(d).own.clear();
      await w.quiet();
    },
  );
}
