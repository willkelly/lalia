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
import 'package:lalia/ui/channel_file_io.dart';
import 'package:lalia/ui/model.dart';
import 'package:lalia/ui/store.dart';
import 'package:lalia/ui/theme.dart';

import 'scale_test.dart' show checkFit;
import 'support/app.dart';
import 'support/hegel.dart';
import 'support/invariants.dart';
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

void toggle(Store store, String id, ChannelOption option) =>
    store.dispatch(ToggleChannelOption(store.state.channelScope, id, option));

void main() {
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
    final options = <(String, ChannelOption)>{};
    const ids = ['#general', '#dev', '#woodworking', '@mira'];
    try {
      final n = tc.draw(integers(min: 1, max: 25));
      for (var i = 0; i < n; i++) {
        final id = tc.draw(sampled(ids));
        final option = tc.draw(sampled(ChannelOption.values));
        if (tc.draw(booleans())) say(store, id, 'in$i', 'line $i');
        if (tc.draw(booleans())) store.dispatch(SelectChat(id));
        final snapshot = jsonEncode(store.state.core.toJson());
        final sent = wire.sent.length;
        final view = store.state.toJson()..remove('channelPrefs');
        toggle(store, id, option);
        expect(wire.sent, hasLength(sent));
        expect(jsonEncode(store.state.core.toJson()), snapshot);
        expect(store.state.toJson()..remove('channelPrefs'), view);
        if (id != '@mira' && !options.add((id, option))) {
          options.remove((id, option));
        }
        for (final chat in ids) {
          expect(
            store.state.muted(chat),
            options.contains((chat, ChannelOption.mute)),
          );
          expect(
            store.state.dimmed(chat),
            options.contains((chat, ChannelOption.dim)),
          );
        }
      }
    } finally {
      await store.close();
      await wire.close();
    }
  });

  property('mute and dim show what the core keeps, and why it refused', (tc) {
    final core = Staged();
    final store = Store(core, clientId: 'a');
    addTearDown(store.dispose);
    final kept = {ChannelOption.mute: false, ChannelOption.dim: false};
    var rev = 0;
    void show({int? seq, String? error}) => core.out.add(
      Snapshot(
        rev: ++rev,
        seq: seq,
        error: error,
        online: false,
        chats: [
          Chat(
            id: '#dev',
            name: 'dev',
            kind: 'channel',
            muted: kept[ChannelOption.mute]!,
            dimmed: kept[ChannelOption.dim]!,
          ),
        ],
        rows: const [],
        extensions: const {'chat_flags': true},
      ),
    );
    show();
    void check() {
      expect(store.state.muted('#dev'), kept[ChannelOption.mute]);
      expect(store.state.dimmed('#dev'), kept[ChannelOption.dim]);
    }

    for (var i = tc.draw(integers(min: 1, max: 8)); i > 0; i--) {
      final option = tc.draw(sampled(ChannelOption.values));
      final on = tc.draw(booleans());
      core.sent.clear();
      store.dispatch(
        SetChatFlag(store.state.channelScope, '#dev', option, on: on),
      );
      check();
      final (command, seq) = core.sent.single;
      expect(command.args, {
        'chat': '#dev',
        'flag': option == ChannelOption.mute ? 'muted' : 'dimmed',
        'on': on,
      });
      final refused = tc.draw(booleans());
      if (!refused) kept[option] = on;
      show(seq: seq, error: refused ? 'Not yet.' : null);
      check();
      expect(store.state.lastError, refused ? 'Not yet.' : isNull);
    }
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
      final option = tc.draw(sampled(ChannelOption.values));
      final other = option == ChannelOption.mute
          ? ChannelOption.dim
          : ChannelOption.mute;
      toggle(store, '#dev', option);
      toggle(store, '#music', other);
      // No await between the save and the next two profile changes.
      peer.push(b, 2);
      final n = tc.draw(integers(min: 1, max: 12));
      for (var i = 0; i < n; i++) {
        toggle(store, '#music', option);
      }
      peer.push(a, 3);
      // The picker hasn't seen A's choices yet. Choosing the same action
      // twice across openings should mean "on", not "off".
      expect(store.state.channelPrefs.enabled('#dev', option), isFalse);
      toggle(store, '#dev', option);
      expect(store.state.channelPrefs.enabled('#dev', option), isTrue);
      await store.flushChannelPreferences();
      expect(store.state.channelPrefs.enabled('#dev', option), isTrue);
      expect(store.state.channelPrefs.enabled('#music', other), isTrue);
      expect(store.state.channelPrefs.enabled('#music', option), isFalse);
      peer.push(b, 4);
      await store.flushChannelPreferences();
      expect(store.state.channelPrefs.enabled('#dev', option), isFalse);
      expect(store.state.channelPrefs.enabled('#music', option), n.isOdd);
      expect(store.state.channelPrefs.enabled('#music', other), isFalse);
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
          'muted': ['#absent'],
          'dimmed': [],
          'extra': future,
        }),
      );
      await open((s) => toggle(s, '#dev', ChannelOption.mute));
      await open((s) => expect(s.state.muted('#dev'), isTrue));
      expect(jsonDecode(file.readAsStringSync()), {
        'muted': ['#absent', '#dev'],
        'dimmed': [],
        'extra': future,
      });
      file.writeAsStringSync('damaged');
      await open((s) {
        expect(s.channelError, contains('session only'));
        toggle(s, '#dev', ChannelOption.dim);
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
          'muted': ['#dev'],
          'dimmed': ['#music'],
          'lastChat': future,
        }),
      );
      final choices = await prefs.read();
      expect(choices.lastChat, isNull);
      expect(choices.muted, {'#dev'});
      expect(choices.dimmed, {'#music'});
      await prefs.write(choices.toggle('#dev', ChannelOption.dim));
      await prefs.write((await prefs.read()).copyWith(lastChat: '#dev'));
      expect(jsonDecode(file.readAsStringSync()), {
        'muted': ['#dev'],
        'dimmed': ['#music', '#dev'],
        'lastChat': future,
      });
    },
  );

  test(
    'restart isolates the profile and both endpoints, even on a live switch',
    () async {
      final root = Directory.systemTemp.createTempSync('channels-');
      addTearDown(() => root.deleteSync(recursive: true));
      final a = 'a' * 64, b = 'b' * 64, c = 'c' * 64;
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
        toggle(s, '#dev', ChannelOption.mute);
        toggle(s, '#music', ChannelOption.dim);
      });
      for (final (profile, local, remote) in [
        ('two', a, b),
        ('one', c, b),
        ('one', a, c),
      ]) {
        await open(profile, local, remote, (s, peer) {
          expect(s.externalMedia, isTrue);
          expect(s.state.channelPrefs.variableWidth, isTrue);
          expect(s.state.muted('#dev'), isFalse);
          expect(s.state.dimmed('#music'), isFalse);
        });
      }
      await open('one', a, b, (s, peer) async {
        expect(s.externalMedia, isFalse);
        expect(s.state.channelPrefs.variableWidth, isFalse);
        expect(s.state.muted('#dev'), isTrue);
        expect(s.state.dimmed('#dev'), isFalse);
        expect(s.state.dimmed('#music'), isTrue);
        final stale = ToggleChannelOption(
          s.state.channelScope,
          '#music',
          ChannelOption.mute,
        );
        final staleFont = SetChatFont(
          s.state.channelScope,
          variableWidth: false,
        );
        final staleMedia = SetExternalMedia(s.state.channelScope, false);
        peer.push(c, 2);
        expect(
          s.externalMedia,
          isFalse,
          reason: 'Wait for this profile’s choices',
        );
        s.dispatch(staleMedia);
        expect(s.state.channelPrefs.externalMedia, isTrue);
        s.dispatch(staleFont);
        expect(s.state.channelPrefs.variableWidth, isTrue);
        s.dispatch(stale);
        expect(s.state.muted('#music'), isFalse);
        expect(s.state.muted('#dev'), isFalse);
        toggle(s, '#dev', ChannelOption.dim);
        peer.push(b, 3);
        expect(s.externalMedia, isFalse);
        await s.flushChannelPreferences();
        expect(s.externalMedia, isFalse);
        expect(s.state.channelPrefs.variableWidth, isFalse);
        s.dispatch(SetChatFont(s.state.channelScope, variableWidth: true));
        s.dispatch(SetExternalMedia(s.state.channelScope, true));
        expect(s.state.muted('#dev'), isTrue);
        expect(s.state.dimmed('#dev'), isFalse);
        toggle(s, '#dev', ChannelOption.mute);
        toggle(s, '#music', ChannelOption.dim);
      });
      await open('one', a, b, (s, peer) {
        expect(s.externalMedia, isTrue);
        expect(s.state.channelPrefs.variableWidth, isTrue);
        expect(s.state.muted('#dev'), isFalse);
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
    'keyboard changes neither select nor read; dim and mute reverse independently',
    (tester) async {
      final store = await pumpApp(tester);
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
          i < 2 && !Focus.of(tester.element(item)).hasPrimaryFocus;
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

      await choose('Mute notifications');
      say(store, '#dev', 'two', 'during');
      await choose('Dim in sidebar');
      expect(
        tester.getSemantics(byId(menu)).label,
        '#dev, dimmed in sidebar, notifications muted',
      );
      expect(store.state.conv('#dev').unread, 2);
      expect(textIn(menu, '2'), findsNothing);
      await choose('Unmute notifications');
      expect(textIn(menu, '2'), findsOneWidget);
      Color? nameColor() =>
          tester.widget<Text>(textIn('chat:#dev', '#dev')).style?.color;
      expect(nameColor(), Lalia.textFaint);
      await choose('Restore brightness in sidebar');
      await tester.tap(composer('#general'));
      await tester.pumpAndSettle();
      expect(nameColor(), Lalia.text);
      expect(typingIn(tester), ['#general']);
      expect(store.state.conv('#general').draft, 'draft');
      expect(tester.getSemantics(byId('chat:#dev')).label, '#dev, 2 unread');
    },
  );

  testWidgets('quiet activity keeps membership, delivery and navigation', (
    tester,
  ) async {
    final store = await pumpApp(tester);
    final directory = store.state.chats.map((c) => c.id).toList();
    final numbers = Map.of(store.state.numbers);
    const chat = '#woodworking';
    toggle(store, chat, ChannelOption.dim);
    toggle(store, chat, ChannelOption.mute);
    say(store, chat, 'one', 'delivered');
    await tester.pump();
    expect(store.state.chats.map((c) => c.id), directory);
    expect(store.state.numbers, numbers);
    expect(store.state.rowsOf(chat).single.text, 'delivered');
    expect(store.state.conv(chat).unread, 1);
    expect(store.state.hiddenUnread, 0);
    checkInvariants(store.state, 'muted, dimmed and collapsed');
    await alt(tester, LogicalKeyboardKey.keyA);
    expect(store.state.activeChat, chat);
    expect(store.state.conv(chat).unread, 0);
    expect(
      tester.getSemantics(byId('chat:$chat')).label,
      '$chat, dimmed in sidebar, notifications muted',
    );
    await tester.enterText(composer(chat), 'reply');
    await pressKey(tester, LogicalKeyboardKey.enter);
    expect(store.state.rowsOf(chat).last.text, 'reply');
    await alt(tester, LogicalKeyboardKey.digit1);
    say(store, chat, 'two', 'new');
    await alt(tester, LogicalKeyboardKey.keyJ);
    await pressKey(tester, LogicalKeyboardKey.digit1);
    await pressKey(tester, LogicalKeyboardKey.digit1);
    expect(store.state.activeChat, chat);
    expect(store.state.rowsOf(chat).last.text, 'new');
  });

  testWidgets(
    'mute removes only message activity from panes and space summaries',
    (tester) async {
      final store = await pumpApp(tester);
      store.dispatch(const SelectChat('#dev', beside: true));
      store.dispatch(const SelectChat('#music', beside: true));
      store.dispatch(const FocusItem('#music'));
      store.dispatch(const MoveColumn(1));
      store.dispatch(const SwitchSpace(-1));
      for (final id in ['#dev', '#music']) {
        toggle(store, id, ChannelOption.mute);
        say(store, id, 'one', 'message');
      }
      say(store, '@mira', 'dm', 'private');
      store.dispatch(const DraftChanged('#dev', 'mine', 4, 4));
      await tester.pumpAndSettle();
      expect(store.state.unreadIn(1), 0);
      checkInvariants(store.state, 'muted in another space');
      expect(byId('activity:#music'), findsNothing);
      expect(textIn('pane:#dev', '1'), findsNothing);
      expect(
        tester.getSemantics(byId('chat:#dev')).label,
        '#dev, draft, notifications muted',
      );
      expect(textIn('chat:@mira', '1'), findsOneWidget);
      for (final id in ['#dev', '#music']) {
        toggle(store, id, ChannelOption.mute);
      }
      await tester.pumpAndSettle();
      expect(textIn('pane:#dev', '1'), findsOneWidget);
      expect(textIn('activity:#music', '1'), findsOneWidget);
      expect(store.state.unreadIn(1), 1);
    },
  );

  testWidgets(
    'channel options fit a narrow drawer at large text and omit DMs',
    (tester) async {
      tester.platformDispatcher.textScaleFactorTestValue = 3;
      addTearDown(tester.platformDispatcher.clearTextScaleFactorTestValue);
      final store = await pumpApp(
        tester,
        size: const Size(320, 480),
        chats: const [
          Chat(id: '#dev', name: '#dev', kind: 'channel'),
          Chat(id: '@mira', name: '@mira', kind: 'dm'),
          safeChannel,
        ],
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
      await tester.tap(find.byTooltip('Conversations'));
      await tester.pumpAndSettle();
      await tester.ensureVisible(byId('chat:@mira'));
      await tester.tap(
        byId('chat:@mira'),
        buttons: 2,
        kind: PointerDeviceKind.mouse,
      );
      await tester.pumpAndSettle();
      expect(find.text('Open beside'), findsOneWidget);
      expect(find.text('Mute notifications'), findsNothing);
      await pressKey(tester, LogicalKeyboardKey.escape);
      await tester.pumpAndSettle();
      expect(find.text('Open beside'), findsNothing);
      await tester.ensureVisible(byId('chat:#dev'));
      await tester.longPress(byId('chat:#dev'));
      await tester.pumpAndSettle();
      checkFit(tester, 'channel menu');
      final item = find.text('Mute notifications');
      // Loading may finish under the menu. "Mute" still means mute.
      store.dispatch(
        ChannelPreferencesReceived(
          store.state.channelScope,
          const ChannelPreferences(muted: {'#dev'}),
        ),
      );
      await tester.pumpAndSettle();
      await tester.ensureVisible(item);
      await tester.pumpAndSettle();
      await tester.tap(item);
      await tester.pumpAndSettle();
      expect(store.state.muted('#dev'), isTrue);
      checkFit(tester, 'muted sidebar row');
      await pressKey(tester, LogicalKeyboardKey.escape);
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
      toggle(store, safeChannel.id, ChannelOption.mute);
      toggle(store, safeChannel.id, ChannelOption.dim);
      store.dispatch(SelectChat(safeChannel.id));
      await tester.pumpAndSettle();
      expect(store.state.muted(safeChannel.id), isTrue);
      final notice = tester.getSemantics(byId('safe-mode')).label;
      expect(notice, contains('Update Lalia on this device.'));
      expect(
        notice,
        contains('Everyone on the network can read these messages.'),
      );
      checkFit(tester, 'muted Safe mode and update notice');
    },
  );
}
