import 'dart:async';
import 'dart:convert';
import 'dart:io';
import 'dart:ui' show PointerDeviceKind;

import 'package:flutter/material.dart' hide Row;
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:hegeltest_flutter/hegeltest_flutter.dart'
    show booleans, integers, sampled;
import 'package:lalia/core/core.dart';
import 'package:lalia/core/protocol.dart';
import 'package:lalia/core/reference_core.dart';
import 'package:lalia/core/voice.dart' show NoiseChoice, VoiceEffect;
import 'package:lalia/ui/channel_choices.dart';
import 'package:lalia/ui/channel_file_io.dart';
import 'package:lalia/ui/model.dart';
import 'package:lalia/ui/sidebar.dart'
    show alertDefault, alertOptions, alertUseDefault;
import 'package:lalia/ui/store.dart';
import 'package:lalia/ui/subtitle_choices.dart';
import 'package:lalia/ui/theme.dart';

import 'scale_test.dart' show checkFit;
import 'support/app.dart';
import 'support/hegel.dart';
import 'support/invariants.dart';
import 'support/level_core.dart';
import 'support/player.dart' show Staged;
import 'support/room.dart';
import 'support/wire.dart';
import 'support/fonts.dart';

class _Peer implements LocalCore {
  _Peer(this.stateFile, this.local, this.remote);

  @override
  final String stateFile;
  final String local;
  final String remote;
  final _out = StreamController<Snapshot>.broadcast(sync: true);
  final commands = <String>[];

  @override
  Stream<Snapshot> get snapshots => _out.stream;

  void push(String peer, int rev) => _out.add(
    Snapshot(
      rev: rev,
      online: true,
      localEndpoint: local,
      remoteEndpoint: peer,
      chats: wireframeDirectory,
      rows: const [],
    ),
  );

  @override
  void send(Command command, int seq) {
    commands.add(command.op);
    if (command.op == 'snapshot') push(remote, 1);
  }

  @override
  Future<void> close() => _out.close();
}

class _Simulator extends ReferenceCore implements LocalCore {
  _Simulator(this.stateFile);
  @override
  final String stateFile;
}

void toggle(Store store, String id) => store.dispatch(
  ToggleChannelOption(store.state.channelScope, id, ChannelOption.dim),
);

void choose(Store store, String id, AlertLevel? level) =>
    store.dispatch(SetAlertLevel(store.state.channelScope, id, level));

void main() {
  const global = (key: 19, trigger: 'Press F19');
  const localKey = (key: 24, trigger: null);

  test('unrecognised talk options stay intact and cannot arm a key', () {
    for (final field in [
      {'key': 10},
      {'key': 25},
      {'key': 19, 'trigger': '  '},
      {'key': 19, 'trigger': global.trigger, 'later': true},
    ]) {
      final saved = readChoices(jsonEncode({'talk': field}));
      expect(saved.choices.talk, initialTalkChoice);
      final text = writeChoices(
        saved.fields,
        saved.choices.copyWith(admin: true),
      );
      expect(readChoices(text).fields['talk'], field);
      expect(
        () => writeChoices(saved.fields, saved.choices.copyWith(talk: global)),
        throwsFormatException,
      );
    }
  });

  test('a talk key save belongs to one opening, even on A/B/A', () async {
    final root = Directory.systemTemp.createTempSync('talk-key-');
    addTearDown(() => root.deleteSync(recursive: true));
    final local = 'c' * 64, a = 'a' * 64, b = 'b' * 64;
    File('${root.path}/$local-$a.json.lock').createSync();
    final peer = _Peer(root.path, local, a);
    final store = Store(peer, clientId: 'switch');
    addTearDown(peer.close);
    addTearDown(store.close);
    final scope = store.state.channelScope;
    final saving = store.saveTalkChoice(scope, global);
    expect(store.state.channelPrefs.talk, initialTalkChoice);
    peer.push(b, 2);
    expect(await store.saveTalkChoice(scope, localKey), isFalse);
    peer.push(a, 3);
    expect(await saving, isFalse);
    await store.flushChannelPreferences();
    expect(store.state.channelPrefs.talk, global);
    peer.push(b, 4);
    await store.flushChannelPreferences();
    expect(store.state.channelPrefs.talk, initialTalkChoice);
    expect(peer.commands, ['snapshot']);
  });

  test('Hold keeps the last saved key on a failed write and restart', () async {
    final root = Directory.systemTemp.createTempSync('hold-');
    addTearDown(() => root.deleteSync(recursive: true));
    final path = '${root.path}/sim';
    File('$path.lock').createSync();
    final file = File('$path.channels');
    for (final first in [true, false]) {
      final driver = _Simulator(path);
      final store = Store(driver, clientId: 'sim');
      try {
        await store.flushDrafts();
        await store.flushChannelPreferences();
        final scope = store.state.channelScope;
        if (first) {
          expect(await store.saveTalkChoice(scope, global), isTrue);
          final saved = file.readAsStringSync();
          file.writeAsStringSync('unreadable');
          expect(await store.saveTalkChoice(scope, localKey), isFalse);
          expect(store.channelError, isNotNull);
          expect(file.readAsStringSync(), 'unreadable');
          file.writeAsStringSync(saved);
        }
        expect(store.state.channelPrefs.talk, global);
        if (!first) {
          expect(await store.saveTalkChoice(scope, localKey), isTrue);
          expect(readChoices(file.readAsStringSync()).choices.talk, localKey);
          expect(await store.saveTalkChoice(scope, initialTalkChoice), isTrue);
          expect(
            readChoices(file.readAsStringSync()).choices.talk,
            initialTalkChoice,
          );
        }
      } finally {
        await store.close();
        await driver.close();
      }
    }
  });

  test('noise choice keeps the old off switch and later fields', () {
    expect(readChoices(null).choices.noise, NoiseChoice.strong);
    expect(
      readChoices('{"suppressNoise":false}').choices.noise,
      NoiseChoice.none,
    );
    const both = '{"suppressNoise":false,"strongNoise":false}';
    expect(readChoices(both).choices.noise, NoiseChoice.none);
    for (final choice in NoiseChoice.values) {
      final prefs = const ChannelPreferences().switched(choice.switches);
      final text = writeChoices({'futureVoice': false}, prefs);
      final next = readChoices(text);
      expect(next.choices.noise, choice);
      expect(next.fields['futureVoice'], isFalse);
      expect(
        next.fields['strongNoise'],
        choice == NoiseChoice.simple ? false : null,
      );
      expect(
        next.fields['suppressNoise'],
        choice == NoiseChoice.none ? false : null,
      );
    }
  });

  setUpAll(loadPackedFonts);
  test('closing without draft storage also closes the core', () async {
    final wire = Wire(ReferenceMachine());
    final store = Store(wire, clientId: 'local');
    var closed = false;
    final listener = wire.snapshots.listen(null, onDone: () => closed = true);
    addTearDown(listener.cancel);
    expect(await store.requestExit(), isTrue);
    expect(closed, isTrue);
  });

  testWidgets('chat font changes keep the draft and reflow the log', (
    tester,
  ) async {
    final store = await pumpApp(tester, size: const Size(1000, 800));
    const chat = '#general';
    final message = List.filled(35, 'a word').join(' ');
    say(store, chat, 'wrapped', message);
    await tester.enterText(composer(chat), 'keep this draft');
    await tester.pumpAndSettle();
    void check(TextStyle font) {
      final line = find.text(message, findRichText: true);
      expect(
        tester.widget<RichText>(line).text.style?.fontFamily,
        font.fontFamily,
      );
      expect(tester.getSize(line).height, greaterThan(25));
      expect(tester.getSize(line).height % 25, 0);
      expect(store.state.conv(chat).draft, 'keep this draft');
      expect(store.state.activeChat, chat);
      expect(tester.takeException(), isNull);
    }

    check(Lalia.chat(true));
    for (final variable in [false, true]) {
      await tester.tap(byId('settings'));
      await tester.pumpAndSettle();
      await tester.tap(find.text('Monospace chat'));
      await tester.pumpAndSettle();
      store.dispatch(const Escape());
      await tester.pumpAndSettle();
      check(Lalia.chat(variable));
    }
  });

  property('personal choices never affect rows, unread state or commands', (
    tc,
  ) async {
    final wire = Wire(ReferenceMachine());
    final store = Store(wire, clientId: 'local');
    final dimmed = <String>{};
    const ids = ['#general', '#dev', '#woodworking', '@mira'];
    try {
      final n = tc.draw(integers(min: 1, max: 25));
      for (var i = 0; i < n; i++) {
        final id = tc.draw(sampled(ids));
        if (tc.draw(booleans())) say(store, id, 'in$i', 'line $i');
        if (tc.draw(booleans())) store.dispatch(SelectChat(id));
        final snapshot = jsonEncode(store.state.core.toJson());
        final sent = wire.sent.length;
        final view = store.state.toJson()..remove('channelPrefs');
        toggle(store, id);
        expect(wire.sent, hasLength(sent));
        expect(jsonEncode(store.state.core.toJson()), snapshot);
        expect(store.state.toJson()..remove('channelPrefs'), view);
        if (id != '@mira' && !dimmed.add(id)) dimmed.remove(id);
        for (final chat in ids) {
          expect(store.state.dimmed(chat), dimmed.contains(chat));
        }
      }
    } finally {
      await store.close();
      await wire.close();
    }
  });

  property('choices show what the core keeps, and why it refused', (tc) {
    final core = Staged();
    final store = Store(core, clientId: 'a');
    addTearDown(store.dispose);
    // Under null the one for all channels.
    const ids = ['#dev', '@mira'];
    var own = <String?, AlertLevel>{};
    var dimmed = false, ready = true;
    var rev = 0;
    AlertLevel level(String id) =>
        own[id] ??
        (id == '#dev'
            ? own[null] ?? AlertLevel.mentions
            : AlertLevel.everything);
    void show({int? seq, String? error}) => core.out.add(
      Snapshot(
        rev: ++rev,
        seq: seq,
        error: error,
        online: false,
        chats: [
          for (final id in ids)
            Chat(
              id: id,
              name: id,
              kind: id == '#dev' ? 'channel' : 'dm',
              ownAlert: ready ? own[id] : null,
              alert: ready ? level(id) : null,
              dimmed: dimmed && id == '#dev',
            ),
        ],
        rows: const [],
        extensions: {
          'chat_flags': true,
          if (ready) 'channel_alert': (own[null] ?? AlertLevel.mentions).name,
        },
      ),
    );
    void check() {
      final s = store.state;
      expect(s.dimmed('#dev'), dimmed);
      for (final id in ids) {
        expect(s.silenced(id), ready && own[id] == AlertLevel.nothing);
        expect(s.quiet(id), ready && level(id) == AlertLevel.nothing);
      }
      for (final id in [null, ...ids]) {
        final items = alertOptions(store, id);
        if (!ready) {
          expect(items, hasLength(1));
          expect(items.single.enabled, isFalse);
          continue;
        }
        // The mark alone says which level is in force.
        expect((items.first.child! as Text).data, 'Notifications');
        final marked = [
          for (final (i, item) in items.skip(1).indexed)
            if ((item.child! as Semantics).properties.checked!)
              AlertLevel.values[i],
        ];
        expect(marked, [
          id == null ? own[null] ?? AlertLevel.mentions : level(id),
        ]);
        // Only a channel has a choice to go back to.
        final back = id == '#dev' && own.containsKey(id);
        expect(items, hasLength(back ? 5 : 4));
      }
    }

    show();
    for (var i = tc.draw(integers(min: 1, max: 8)); i > 0; i--) {
      if (!ready || tc.draw(integers(min: 0, max: 5)) == 0) {
        ready = !ready;
        show();
        check();
        continue;
      }
      core.sent.clear();
      final next = {...own};
      var dims = dimmed;
      final Map<String, Object?> args;
      if (tc.draw(booleans())) {
        dims = !dimmed;
        store.dispatch(SetChatDim(store.state.channelScope, '#dev', on: dims));
        args = {'chat': '#dev', 'on': dims};
      } else {
        final id = tc.draw(sampled([null, ...ids]));
        final items = alertOptions(store, id);
        final at = tc.draw(integers(min: 1, max: items.length - 1));
        items[at].onTap!();
        final level = at > 3 ? null : AlertLevel.values[at - 1];
        level == null ? next.remove(id) : next[id] = level;
        args = {'chat': ?id, 'level': ?level?.name};
      }
      // The old one until the core has it.
      check();
      final (command, seq) = core.sent.single;
      expect(command.args, args);
      final refused = tc.draw(booleans());
      if (!refused) (own, dimmed) = (next, dims);
      show(seq: seq, error: refused ? 'Not yet.' : null);
      check();
      expect(store.state.lastError, refused ? 'Not yet.' : isNull);
    }
  });

  test('a pin and a move made early go over the saved list', () async {
    final root = Directory.systemTemp.createTempSync('early-list-');
    addTearDown(() => root.deleteSync(recursive: true));
    final local = 'c' * 64, remote = 'a' * 64;
    File('${root.path}/$local-$remote.json.lock').createSync();
    Future<void> open(void Function(Store) act, void Function(Store) check) =>
        () async {
          final peer = _Peer(root.path, local, remote);
          final store = Store(peer, clientId: 'early');
          try {
            act(store);
            await store.flushDrafts();
            await store.flushChannelPreferences();
            check(store);
            expect(store.channelError, isNull);
          } finally {
            await store.close();
            await peer.close();
          }
        }();

    List<String> ids(Store s) => [for (final c in s.state.channels) c.id];
    late List<String> saved;
    await open((_) {}, (s) {
      final scope = s.state.channelScope;
      s.dispatch(PinChannel(scope, '#music', on: true));
      s.dispatch(MoveChannel(scope, '#dev', '#general', after: false));
      saved = ids(s);
      expect(saved.take(3), ['#music', '#dev', '#general']);
    });
    await open((s) {
      // The saved list is not here yet.
      expect(ids(s), isNot(saved));
      final scope = s.state.channelScope;
      s.dispatch(PinChannel(scope, '#dev', on: true));
    }, (s) => expect(ids(s), ['#music', '#dev', ...saved.skip(2)]));
    await open((_) {}, (s) {
      expect(ids(s).take(3), ['#music', '#dev', '#general']);
    });
  });

  property('rapid A/B/A changes merge with the right history before close', (
    tc,
  ) async {
    final root = Directory.systemTemp.createTempSync('channel-switch-');
    final local = 'c' * 64, a = 'a' * 64, b = 'b' * 64;
    File('${root.path}/$local-$a.json.lock').createSync();
    final peer = _Peer(root.path, local, a);
    final store = Store(peer, clientId: 'switch');
    try {
      await store.flushDrafts();
      await store.flushChannelPreferences();
      const option = ChannelOption.dim;
      void chooseNoise(NoiseChoice choice) =>
          store.dispatch(SetNoiseChoice(store.state.channelScope, choice));
      chooseNoise(NoiseChoice.simple);
      void subtitles(SubtitleChoices changes) =>
          store.dispatch(SetFilmSubtitles(store.state.channelScope, changes));
      const english = (language: 'en', forced: false, hearing: true);
      subtitles(const SubtitleChoices(bySound: {'ja': english}, last: english));
      toggle(store, '#dev');
      toggle(store, '#music');
      // No await between the save and the next two profile changes.
      peer.push(b, 2);
      expect(store.voiceEffectsOff, contains(VoiceEffect.strong));
      chooseNoise(NoiseChoice.none);
      final n = tc.draw(integers(min: 1, max: 12));
      for (var i = 0; i < n; i++) {
        toggle(store, '#music');
      }
      peer.push(a, 3);
      expect(store.voiceEffectsOff, contains(VoiceEffect.strong));
      final size = tc.draw(sampled(subtitleSizes));
      subtitles(SubtitleChoices(size: size));
      subtitles(const SubtitleChoices(bySound: {'en': null}));
      // The picker hasn't seen A's choices yet. Choosing the same action
      // twice across openings should mean "on", not "off".
      expect(store.state.channelPrefs.enabled('#dev', option), isFalse);
      toggle(store, '#dev');
      expect(store.state.channelPrefs.enabled('#dev', option), isTrue);
      await store.flushChannelPreferences();
      expect(store.state.channelPrefs.enabled('#dev', option), isTrue);
      expect(store.state.channelPrefs.enabled('#music', option), isTrue);
      expect(store.state.channelPrefs.noise, NoiseChoice.simple);
      expect(store.state.channelPrefs.filmSubtitles.bySound, {
        'ja': english,
        'en': null,
      });
      expect(store.state.channelPrefs.filmSubtitles.last, english);
      expect(store.state.channelPrefs.filmSubtitles.size, size);
      expect(store.voiceEffectsOff, contains(VoiceEffect.strong));
      peer.push(b, 4);
      await store.flushChannelPreferences();
      expect(store.state.channelPrefs.filmSubtitles.isEmpty, isTrue);
      expect(store.state.channelPrefs.noise, NoiseChoice.none);
      expect(store.voiceEffectsOff, isNot(contains(VoiceEffect.strong)));
      expect(store.voiceEffectsOff, contains(VoiceEffect.noise));
      expect(store.state.channelPrefs.enabled('#dev', option), isFalse);
      expect(store.state.channelPrefs.enabled('#music', option), n.isOdd);
      peer.push(a, 5);
      chooseNoise(NoiseChoice.strong);
      expect(store.voiceEffectsOff, isNot(contains(VoiceEffect.strong)));
      await store.flushChannelPreferences();
      expect(store.state.channelPrefs.noise, NoiseChoice.strong);
      expect(store.channelError, isNull);
      expect(peer.commands, ['snapshot']);
    } finally {
      await store.close();
      await peer.close();
      root.deleteSync(recursive: true);
    }
  }, testCases: 12);

  test(
    'simulator choices survive restart; unreadable options stay intact',
    () async {
      final root = Directory.systemTemp.createTempSync('channels-');
      addTearDown(() => root.deleteSync(recursive: true));
      final path = '${root.path}/sim';
      File('$path.lock').createSync();
      Future<void> open(void Function(Store) check) async {
        final driver = _Simulator(path);
        final store = Store(driver, clientId: 'sim');
        try {
          await store.flushDrafts();
          await store.flushChannelPreferences();
          check(store);
        } finally {
          await store.close();
          await driver.close();
        }
      }

      final file = File('$path.channels');
      const future = {
        'nested': [true, null, 'future'],
      };
      file.writeAsStringSync(
        jsonEncode({
          'dimmed': ['#absent'],
          'extra': future,
        }),
      );
      await open((s) => toggle(s, '#dev'));
      await open((s) => expect(s.state.dimmed('#dev'), isTrue));
      expect(jsonDecode(file.readAsStringSync()), {
        'dimmed': ['#absent', '#dev'],
        'extra': future,
      });
      var before = NoiseChoice.strong;
      for (final choice in [
        NoiseChoice.simple,
        NoiseChoice.none,
        NoiseChoice.strong,
      ]) {
        await open((s) {
          expect(s.state.channelPrefs.noise, before);
          s.dispatch(SetNoiseChoice(s.state.channelScope, choice));
          expect(s.state.channelPrefs.noise, choice);
          expect(s.voiceEffectsOff, s.state.channelPrefs.effectsOff);
        });
        before = choice;
      }
      await open((s) => expect(s.state.channelPrefs.noise, NoiseChoice.strong));
      file.writeAsStringSync('damaged');
      await open((s) {
        expect(s.channelError, contains('session only'));
        toggle(s, '#dev');
        expect(s.state.dimmed('#dev'), isTrue);
        say(s, '#dev', 'one', 'hello');
        expect(s.state.conv('#dev').unread, 1);
      });
      expect(file.readAsStringSync(), 'damaged');
    },
  );

  test(
    'a future lastChat survives selection and channel option changes',
    () async {
      final root = Directory.systemTemp.createTempSync('channels-');
      addTearDown(() => root.deleteSync(recursive: true));
      final local = 'a' * 64, network = 'b' * 64;
      final file = File('${root.path}/network-$network-$local.channels');
      final prefs = ChannelFile(root.path, (
        simulated: false,
        localEndpoint: local,
        remoteEndpoint: null,
        networkId: network,
      ));
      const future = {
        'chats': ['#dev', '#music'],
      };
      file.writeAsStringSync(
        jsonEncode({
          'dimmed': ['#music'],
          'lastChat': future,
          'filmSound': future,
        }),
      );
      final choices = await prefs.read();
      expect(choices.lastChat, isNull);
      expect(choices.filmSound, isNull);
      expect(choices.dimmed, {'#music'});
      await prefs.write(choices.toggle('#dev', ChannelOption.dim));
      await prefs.write(
        (await prefs.read()).copyWith(lastChat: '#dev', filmSound: 'ja'),
      );
      expect(jsonDecode(file.readAsStringSync()), {
        'dimmed': ['#music', '#dev'],
        'lastChat': future,
        'filmSound': future,
      });
    },
  );

  test(
    'restart isolates the profile and both endpoints, even on a live switch',
    () async {
      final root = Directory.systemTemp.createTempSync('channels-');
      addTearDown(() => root.deleteSync(recursive: true));
      final a = 'a' * 64, b = 'b' * 64, c = 'c' * 64;
      const atFirst = {VoiceEffect.echo};
      const off = {VoiceEffect.noise, VoiceEffect.positional};
      var run = 0;
      Future<void> open(
        String profile,
        String local,
        String remote,
        FutureOr<void> Function(Store, _Peer) check,
      ) async {
        final dir = Directory('${root.path}/$profile')..createSync();
        File('${dir.path}/$local-$remote.json.lock').createSync();
        final peer = _Peer(dir.path, local, remote);
        final store = Store(peer, clientId: 'run${++run}');
        try {
          await store.flushDrafts();
          await store.flushChannelPreferences();
          expect(store.state.baseline, isTrue);
          await check(store, peer);
          expect(store.channelError, isNull);
          expect(peer.commands, ['snapshot']);
        } finally {
          await store.close();
          await peer.close();
        }
      }

      await open('one', a, b, (s, peer) {
        s.dispatch(SetChatFont(s.state.channelScope, variableWidth: false));
        s.dispatch(SetExternalMedia(s.state.channelScope, false));
        s.dispatch(SetFilmVolume(s.state.channelScope, 35));
        s.dispatch(SetFilmSound(s.state.channelScope, 'ja'));
        s.dispatch(
          SetFilmSubtitles(
            s.state.channelScope,
            const SubtitleChoices(size: 150, bySound: {'ja': null}),
          ),
        );
        for (final effect in {...off, ...atFirst}) {
          final on = atFirst.contains(effect);
          s.dispatch(SetVoiceEffect(s.state.channelScope, effect, on));
        }
        toggle(s, '#music');
      });
      for (final (profile, local, remote) in [
        ('two', a, b),
        ('one', c, b),
        ('one', a, c),
      ]) {
        await open(profile, local, remote, (s, peer) {
          expect(s.externalMedia, isTrue);
          expect(s.state.channelPrefs.filmVolume, 100);
          expect(s.state.channelPrefs.filmSound, isNull);
          expect(s.state.channelPrefs.filmSubtitles.isEmpty, isTrue);
          expect(s.state.channelPrefs.effectsOff, atFirst);
          expect(s.state.channelPrefs.variableWidth, isTrue);
          expect(s.state.dimmed('#music'), isFalse);
        });
      }
      await open('one', a, b, (s, peer) async {
        expect(s.externalMedia, isFalse);
        expect(s.state.channelPrefs.filmVolume, 35);
        expect(s.state.channelPrefs.filmSound, 'ja');
        expect(s.state.channelPrefs.filmSubtitles.size, 150);
        expect(s.state.channelPrefs.filmSubtitles.bySound, {'ja': null});
        expect(s.state.channelPrefs.effectsOff, off);
        expect(s.state.channelPrefs.variableWidth, isFalse);
        expect(s.state.dimmed('#dev'), isFalse);
        expect(s.state.dimmed('#music'), isTrue);
        final stale = ToggleChannelOption(
          s.state.channelScope,
          '#music',
          ChannelOption.dim,
        );
        final staleFont = SetChatFont(
          s.state.channelScope,
          variableWidth: false,
        );
        final staleMedia = SetExternalMedia(s.state.channelScope, false);
        final staleEffect = SetVoiceEffect(
          s.state.channelScope,
          VoiceEffect.echo,
          true,
        );
        peer.push(c, 2);
        expect(
          s.externalMedia,
          isFalse,
          reason: 'Wait for this profile’s choices',
        );
        s.dispatch(staleMedia);
        expect(s.state.channelPrefs.externalMedia, isTrue);
        s.dispatch(staleEffect);
        expect(s.state.channelPrefs.effectsOff, atFirst);
        s.dispatch(staleFont);
        expect(s.state.channelPrefs.variableWidth, isTrue);
        s.dispatch(stale);
        expect(s.state.dimmed('#music'), isFalse);
        toggle(s, '#dev');
        peer.push(b, 3);
        expect(s.externalMedia, isFalse);
        await s.flushChannelPreferences();
        expect(s.externalMedia, isFalse);
        expect(s.state.channelPrefs.variableWidth, isFalse);
        s.dispatch(SetChatFont(s.state.channelScope, variableWidth: true));
        s.dispatch(SetExternalMedia(s.state.channelScope, true));
        expect(s.state.channelPrefs.effectsOff, off);
        for (final effect in {...off, ...atFirst}) {
          final on = off.contains(effect);
          s.dispatch(SetVoiceEffect(s.state.channelScope, effect, on));
        }
        expect(s.state.dimmed('#music'), isTrue);
        expect(s.state.dimmed('#dev'), isFalse);
        toggle(s, '#music');
      });
      await open('one', a, b, (s, peer) {
        expect(s.externalMedia, isTrue);
        expect(s.state.channelPrefs.effectsOff, atFirst);
        expect(s.state.channelPrefs.variableWidth, isTrue);
        expect(s.state.dimmed('#music'), isFalse);
      });
      await open(
        'one',
        a,
        c,
        (s, peer) => expect(s.state.dimmed('#dev'), isTrue),
      );
    },
  );

  testWidgets(
    'keyboard changes neither select nor read; dim and the level reverse independently',
    (tester) async {
      final store = await pumpApp(tester, core: LevelCore());
      await tester.enterText(composer('#general'), 'draft');
      say(store, '#dev', 'one', 'before');
      const menu = 'chat:#dev';
      Future<void> choose(String label) async {
        if (focusedId() != menu) await tabTo(tester, menu);
        expect(focusedId(), menu);
        await chord(tester, LogicalKeyboardKey.f10, shift: true);
        await tester.pumpAndSettle();
        final item = find.text(label);
        for (
          var i = 0;
          i < 8 && !Focus.of(tester.element(item)).hasPrimaryFocus;
          i++
        ) {
          await pressKey(tester, LogicalKeyboardKey.tab);
        }
        expect(Focus.of(tester.element(item)).hasPrimaryFocus, isTrue);
        await pressKey(tester, LogicalKeyboardKey.enter);
        await tester.pumpAndSettle();
        expect(store.state.activeChat, '#general');
        expect(store.state.dialog, isNull);
      }

      await choose('Nothing');
      say(store, '#dev', 'two', 'during');
      await choose('Dim in sidebar');
      expect(
        tester.getSemantics(byId(menu)).label,
        '#dev, dimmed in sidebar, notifications off, 2 unread',
      );
      expect(store.state.conv('#dev').unread, 2);
      Color? countColor() =>
          tester.widget<Text>(textIn(menu, '2')).style?.color;
      expect(countColor(), Look.standard.textDim);
      await choose(alertUseDefault);
      expect(countColor(), Look.standard.text);
      Color? nameColor() =>
          tester.widget<Text>(textIn('chat:#dev', '#dev')).style?.color;
      expect(nameColor(), Look.standard.textFaint);
      await choose('Restore brightness in sidebar');
      await tester.tap(composer('#general'));
      await tester.pumpAndSettle();
      expect(nameColor(), Look.standard.text);
      expect(typingIn(tester), ['#general']);
      expect(store.state.conv('#general').draft, 'draft');
      expect(tester.getSemantics(byId('chat:#dev')).label, '#dev, 2 unread');
    },
  );

  testWidgets('the settings have the choice for channels without their own', (
    tester,
  ) async {
    final store = await pumpApp(tester, core: LevelCore());
    choose(store, '#dev', AlertLevel.mentions);
    await tester.tap(byId('settings'));
    await tester.pumpAndSettle();
    final row = find.text(alertDefault);
    await tester.ensureVisible(row);
    expect(find.text('Notifications: Mentions and replies'), findsOneWidget);
    await tester.tap(row);
    await tester.pumpAndSettle();
    await tester.tap(find.text('Nothing'));
    await tester.pumpAndSettle();
    expect(find.text('Notifications: Nothing'), findsOneWidget);
    expect(store.state.chat('#music')!.alert, AlertLevel.nothing);
    expect(store.state.chat('#dev')!.alert, AlertLevel.mentions);
    expect(store.state.chat('@mira')!.alert, AlertLevel.everything);
    // The sign stands only where the person chose it for the chat itself.
    expect(store.state.silenced('#music'), isFalse);
    checkInvariants(store.state, 'channels are silent');
  });

  testWidgets(
    'the settings say that no message sound came out, until one has played',
    (tester) async {
      const channel = MethodChannel('lalia/notify');
      final messenger = tester.binding.defaultBinaryMessenger;
      // It had failed before this window listened.
      messenger.setMockMethodCallHandler(
        channel,
        (call) async => call.method == 'silent' ? true : null,
      );
      addTearDown(() => messenger.setMockMethodCallHandler(channel, null));
      await pumpApp(tester, core: LevelCore());
      await tester.tap(byId('settings'));
      await tester.pumpAndSettle();
      final sentence = find.text(
        'No sound: Lalia found no sound output on this computer.',
      );
      final sound = find.text('Message sound');
      await tester.ensureVisible(sound);
      expect(sentence, findsOneWidget);
      Future<void> told(bool silent) async {
        await messenger.handlePlatformMessage(
          channel.name,
          channel.codec.encodeMethodCall(MethodCall('silent', silent)),
          (_) {},
        );
        await tester.pumpAndSettle();
      }

      await told(false);
      expect(sentence, findsNothing);
      await told(true);
      expect(sentence, findsOneWidget);
      // Without a wish for sound there is nothing to say.
      await tester.tap(sound);
      await tester.pumpAndSettle();
      expect(sentence, findsNothing);
      expect(tester.takeException(), isNull);
    },
    variant: TargetPlatformVariant.only(TargetPlatform.linux),
  );

  testWidgets('quiet activity keeps membership, delivery and navigation', (
    tester,
  ) async {
    final store = await pumpApp(tester, core: LevelCore());
    final directory = store.state.chats.map((c) => c.id).toList();
    final numbers = Map.of(store.state.numbers);
    const chat = '#woodworking';
    store.dispatch(SetChatDim(store.state.channelScope, chat, on: true));
    choose(store, chat, AlertLevel.nothing);
    say(store, chat, 'one', 'delivered');
    await tester.pump();
    expect(store.state.chats.map((c) => c.id), directory);
    expect(store.state.numbers, numbers);
    expect(store.state.rowsOf(chat).single.text, 'delivered');
    expect(store.state.conv(chat).unread, 1);
    expect(store.state.hiddenUnread, 0);
    checkInvariants(store.state, 'silent, dimmed and collapsed');
    await alt(tester, LogicalKeyboardKey.keyA);
    expect(store.state.activeChat, chat);
    expect(store.state.conv(chat).unread, 0);
    expect(
      tester.getSemantics(byId('chat:$chat')).label,
      '$chat, dimmed in sidebar, notifications off',
    );
    await tester.enterText(composer(chat), 'reply');
    await pressKey(tester, LogicalKeyboardKey.enter);
    expect(store.state.rowsOf(chat).last.text, 'reply');
    await alt(tester, LogicalKeyboardKey.digit1);
    say(store, chat, 'two', 'new');
    await alt(tester, LogicalKeyboardKey.keyJ);
    await pressKey(tester, LogicalKeyboardKey.digit0);
    await pressKey(tester, LogicalKeyboardKey.digit7);
    expect(store.state.activeChat, chat);
    expect(store.state.rowsOf(chat).last.text, 'new');
  });

  testWidgets(
    'a silent chat has a grey number and adds nothing to space summaries',
    (tester) async {
      final store = await pumpApp(tester, core: LevelCore());
      store.dispatch(const SelectChat('#dev', beside: true));
      store.dispatch(const SelectChat('#music', beside: true));
      store.dispatch(const FocusItem('#music'));
      store.dispatch(const MoveColumn(1));
      store.dispatch(const SwitchSpace(-1));
      for (final id in ['#dev', '#music']) {
        choose(store, id, AlertLevel.nothing);
        say(store, id, 'one', 'message');
      }
      say(store, '@mira', 'dm', 'private');
      store.dispatch(const DraftChanged('#dev', 'mine', 4, 4));
      await tester.pumpAndSettle();
      expect(store.state.unreadIn(1), 0);
      checkInvariants(store.state, 'silent in another space');
      expect(byId('activity:#music'), findsNothing);
      Color? countColor() =>
          tester.widget<Text>(textIn('pane:#dev', '1')).style?.color;
      expect(countColor(), Look.standard.textDim);
      expect(
        tester.getSemantics(byId('chat:#dev')).label,
        '#dev, unsent text, notifications off, 1 unread',
      );
      expect(textIn('chat:@mira', '@1'), findsOneWidget);
      for (final id in ['#dev', '#music']) {
        choose(store, id, null);
      }
      await tester.pumpAndSettle();
      expect(countColor(), Look.standard.accentOn);
      expect(textIn('activity:#music', '1'), findsOneWidget);
      expect(store.state.unreadIn(1), 1);
    },
  );

  testWidgets('the options of a chat fit a narrow drawer at large text', (
    tester,
  ) async {
    tester.platformDispatcher.textScaleFactorTestValue = 3;
    addTearDown(tester.platformDispatcher.clearTextScaleFactorTestValue);
    final store = await pumpApp(
      tester,
      size: const Size(320, 480),
      core: LevelCore(
        chats: const [
          Chat(id: '#dev', name: '#dev', kind: 'channel'),
          Chat(id: '@mira', name: '@mira', kind: 'dm'),
          safeChannel,
        ],
      ),
    );
    await chord(tester, LogicalKeyboardKey.keyK, control: true);
    // Only the first result may be on screen at this text size.
    await tester.pump();
    tester.testTextInput.enterText('mira');
    await tester.pumpAndSettle();
    expect(byId('picker:@mira'), findsOneWidget);
    tester.testTextInput.enterText('safe');
    await tester.pumpAndSettle();
    expect(byId('picker:#safe-mode'), findsOneWidget);
    checkFit(tester, 'channel picker');
    await pressKey(tester, LogicalKeyboardKey.escape);
    await tester.pumpAndSettle();
    await tester.tap(byHint('Conversations'));
    await tester.pumpAndSettle();
    await tester.ensureVisible(byId('chat:@mira'));
    await tester.pumpAndSettle();
    await tester.tap(
      byId('chat:@mira'),
      buttons: 2,
      kind: PointerDeviceKind.mouse,
    );
    await tester.pumpAndSettle();
    expect(find.text('Open beside'), findsOneWidget);
    expect(find.text('Nothing'), findsOneWidget);
    expect(find.textContaining('Dim'), findsNothing);
    checkFit(tester, 'menu of a private chat');
    await pressKey(tester, LogicalKeyboardKey.escape);
    await tester.pumpAndSettle();
    expect(find.text('Open beside'), findsNothing);
    await tester.ensureVisible(byId('chat:#dev'));
    await tester.pumpAndSettle();
    await tester.longPress(byId('chat:#dev'));
    await tester.pumpAndSettle();
    checkFit(tester, 'channel menu');
    final item = find.text('Nothing');
    await tester.ensureVisible(item);
    await tester.pumpAndSettle();
    await tester.tap(item);
    await tester.pumpAndSettle();
    expect(store.state.silenced('#dev'), isTrue);
    checkFit(tester, 'silent sidebar row');
    await pressKey(tester, LogicalKeyboardKey.escape);
    choose(store, safeChannel.id, AlertLevel.nothing);
    store.dispatch(
      CoreSnapshot(
        Snapshot.fromJson({
          ...store.state.core.toJson(),
          'rev': store.state.core.rev + 1,
          'safe_mode': 'text_only',
          'update_needed': 'local',
        }),
      ),
    );
    store.dispatch(SelectChat(safeChannel.id));
    await tester.pumpAndSettle();
    expect(store.state.silenced(safeChannel.id), isTrue);
    final notice = tester.getSemantics(byId('safe-mode')).label;
    expect(notice, contains('Update Lalia on this device.'));
    expect(
      notice,
      contains('Everyone on the network can read these messages.'),
    );
    checkFit(tester, 'silent Safe mode and update notice');
  });
}
