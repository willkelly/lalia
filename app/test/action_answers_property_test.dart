import 'dart:async';
import 'dart:convert';

import 'package:flutter/services.dart';
import 'package:flutter/widgets.dart'
    show EditableText, EditableTextState, SizedBox, UniqueKey;
import 'package:flutter_test/flutter_test.dart';
import 'package:hegeltest_flutter/hegeltest_flutter.dart'
    show TestCase, booleans, integers, sampled;
import 'package:lalia/core/core.dart';
import 'package:lalia/core/protocol.dart';
import 'package:lalia/ui/app.dart';
import 'package:lalia/ui/model.dart';
import 'package:lalia/ui/store.dart';

import 'support/fonts.dart';
import 'support/hegel.dart';
import 'support/player.dart';

final _chat = generalChannel.id;

/// A node that answers by action ID as T2 says: the same content again is
/// the same answer, other content is refused with the message it became.
class _Node {
  Staged core = Staged();
  final drafts = <String, List<SavedDraft>>{};
  List<int>? settings;

  /// The settings that the app could not read.
  final aside = <List<int>>[];
  List<Chat> chats = const [generalChannel];
  List<Doc>? docs;
  final posts = <String, String>{};
  final _actions = <String, (String, String)>{};
  int rev = 0;

  void show({int? seq, String? error, String? alreadySent}) => core.out.add(
    Snapshot(
      rev: ++rev,
      seq: seq,
      error: error,
      online: false,
      chats: chats,
      docs: docs,
      rows: [
        for (final (i, MapEntry(:key, :value)) in posts.entries.indexed)
          Row(
            chat: _chat,
            id: 'row-$i',
            eventId: key,
            author: localMember,
            text: value,
            status: 'sent',
          ),
      ],
      defaultChat: _chat,
      localEndpoint: '1' * 64,
      networkId: '2' * 64,
      extensions: {
        'changes_posts': true,
        'answers_actions': true,
        'already_sent': ?alreadySent,
      },
    ),
  );

  /// Handle what was sent. [saves] says whether the disk takes it, and
  /// [answers] whether the app hears about it.
  void handle({required bool saves, required bool answers}) {
    final (command, seq) = core.sent.removeLast();
    final edit = command.op == 'edit_post';
    // Not `expect`, which may not run while the tester pumps.
    if (!edit && command.op != 'submit') throw StateError(command.op);
    final id = command.args[edit ? 'opid' : 'id']! as String;
    final text = command.args['text']! as String;
    if (_actions[id] case (final item, final before)) {
      if (!answers) return show(seq: seq, error: 'No answer.');
      return before == text
          ? show(seq: seq)
          : show(seq: seq, error: 'Other content.', alreadySent: item);
    }
    if (saves) {
      final item = edit
          ? command.args['msg']! as String
          : '${posts.length + 1}'.padLeft(96, '0');
      posts[item] = text;
      _actions[id] = (item, text);
      // In the same transaction as the message.
      for (final list in drafts.values) {
        list.removeWhere((d) => d.action == id);
      }
    }
    show(seq: seq, error: saves && answers ? null : 'No answer.');
  }
}

/// One start of the app on the profile of [node].
class _Run extends Staged implements DraftStore {
  _Run(this.node);
  final _Node node;

  /// A process that is gone writes nothing more.
  bool dead = false;

  @override
  Future<List<SavedDraft>> loadDrafts() async => [
    for (final list in node.drafts.values) ...list,
  ];

  @override
  Future<void> saveDrafts(String chat, List<SavedDraft> drafts) async {
    // A disk takes its time, and the process can end meanwhile.
    for (var i = 0; i < 4; i++) {
      await null;
    }
    if (dead) return;
    node.drafts[chat] = [
      for (final d in drafts)
        if (node._actions[d.action]?.$2 != d.text) d,
    ];
  }

  @override
  Future<List<int>?> loadSettings() async => node.settings;

  @override
  Future<void> saveSettings(List<int> settings, {required bool keepOld}) async {
    for (var i = 0; i < 4; i++) {
      await null;
    }
    if (dead) return;
    if (keepOld) node.aside.add(node.settings!);
    node.settings = settings;
  }

  /// Whether the disk takes what is sent while the window closes.
  bool saves = true;

  @override
  Future<bool> settled() async {
    for (var i = 0; i < 4; i++) {
      await null;
    }
    sent.removeWhere((c) => c.$1.op != 'submit');
    final all = saves || sent.isEmpty;
    while (sent.isNotEmpty) {
      node.handle(saves: saves, answers: true);
    }
    return all;
  }

  @override
  Future<void> close() async {
    if (!await settled()) throw const CoreFailure('Not saved.');
    for (var i = 0; i < 4; i++) {
      await null;
    }
  }
}

void main() {
  property('a text that is changed after a lost answer or a restart is never '
      'lost, and never posted beside the old one unless the person says so', (
    TestCase tc,
  ) async {
    final node = _Node();
    late Store store;
    var starts = 0;
    Future<void> start() async {
      node.core = _Run(node);
      store = Store(node.core, clientId: 'start-${++starts}');
      node.show();
      await store.flushDrafts();
      // Loading can have let a second answer through.
      node.show();
      store.dispatch(const ViewportChanged(fit: 1, lines: 40));
      store.dispatch(SelectChat(_chat));
      await store.flushDrafts();
      node.core.sent.clear();
    }

    // What the person typed is saved without a close.
    Future<void> restart() async {
      await store.flushDrafts();
      store.dispose();
      await start();
    }

    // The app ends in the middle of what it does.
    Future<void> crash() async {
      (node.core as _Run).dead = true;
      store.dispose();
      await start();
    }

    await start();
    addTearDown(() => store.dispose());

    var texts = 0;
    var expected = 0;
    for (var turn = tc.draw(integers(min: 1, max: 3)); turn > 0; turn--) {
      // One message, with as many lost answers and changes as drawn.
      var wanted = 'text ${++texts}';
      void type() =>
          store.dispatch(DraftChanged(_chat, wanted, wanted.length, 0));
      // After a new start the text is in its place, or it was sent.
      bool wasSent() {
        final typed =
            store.state.dialog?.toJson()['text'] ??
            store.state.conv(_chat).draft;
        if (typed == '') {
          expect(node.posts.values, contains(wanted), reason: 'it was sent');
          return true;
        }
        expect(typed, wanted);
        return false;
      }

      type();
      expected++;
      for (var tries = 0; ; tries++) {
        // From the sixth try on every answer arrives.
        expect(tries, lessThan(20), reason: 'the app never comes to an end');
        if (tc.draw(booleans())) {
          await restart();
          if (wasSent()) break;
        }
        // Typing is saved after a moment, so only the sending is cut short.
        final crashes = tries <= 4 && tc.draw(booleans());
        if (crashes) await store.flushDrafts();
        final conv = store.state.conv(_chat);
        if (store.state.dialog is PostDialog) {
          store.dispatch(const SavePost());
        } else if (conv.sentAs case final sent?) {
          // Enter does nothing here: the person has to choose.
          store.dispatch(Submit(_chat, nowMs: tries));
          expect(node.core.sent, isEmpty);
          expect(node.posts[sent], isNot(wanted));
          if (tc.draw(booleans())) {
            store.dispatch(ChangeSent(_chat));
            expect(conv.draft, isNotEmpty);
            continue;
          }
          expected = node.posts.length + 1;
          store.dispatch(SendAsNew(_chat, nowMs: tries));
        } else {
          store.dispatch(Submit(_chat, nowMs: tries));
        }
        if (crashes) {
          final steps = tc.draw(integers(min: 0, max: 8));
          for (var i = 0; i < steps; i++) {
            await null;
          }
          if (node.core.sent.isNotEmpty) {
            node.handle(saves: tc.draw(booleans()), answers: false);
          }
          await crash();
          if (wasSent()) break;
          continue;
        }
        await store.flushDrafts();
        if (node.core.sent.isEmpty) {
          // Only an edit that first shows another text sends nothing.
          expect((store.state.dialog as PostDialog?)?.error, isNotNull);
          continue;
        }
        final (saves, answers) = tries > 4
            ? (true, true)
            : tc.draw(sampled([(true, true), (true, false), (false, false)]));
        node.handle(saves: saves, answers: answers);
        // An edit can go on by itself after "already saved".
        for (;;) {
          await store.flushDrafts();
          if (node.core.sent.isEmpty) break;
          node.handle(saves: true, answers: true);
        }
        if (tc.draw(booleans())) await restart();
        final open = store.state.dialog as PostDialog?;
        final now = store.state.conv(_chat);
        if (open == null && now.draft.isEmpty && now.copies.isEmpty) break;
        expect(open?.text ?? now.draft, wanted, reason: 'the text is kept');
        if (open == null && tc.draw(booleans())) {
          // Clearing the field begins something new. The app must not ask
          // about the old text, whatever became of it.
          store.dispatch(const DraftChanged('#general', '', 0, 0));
          wanted = 'text ${++texts}';
          expected = node.posts.length + 1;
          type();
          store.dispatch(Submit(_chat, nowMs: tries));
          await store.flushDrafts();
          node.handle(saves: true, answers: true);
          expect(store.state.conv(_chat).sentAs, isNull);
          expect(store.state.conv(_chat).draft, isEmpty);
          break;
        }
        if (tc.draw(booleans())) {
          wanted = 'text ${++texts}';
          open == null ? type() : store.dispatch(PostTextChanged(wanted));
        }
      }
      expect(node.posts.values.where((t) => t == wanted), hasLength(1));
      expect(node.posts, hasLength(expected));
    }
  });

  property('font, outside media, hidden notes and the last chat come back '
      'after every restart, and what cannot be read is kept', (tc) async {
    final other = '#native-${'3' * 64}';
    final node = _Node()
      ..chats = [
        generalChannel,
        Chat(id: other, name: 'other', kind: 'channel'),
      ]
      ..docs = [
        Doc(
          chat: _chat,
          id: 'notes',
          title: 'Notes',
          text: '',
          revision: 0,
          saved: true,
          pending: false,
          shared: 0,
          retained: 0,
          editable: true,
          editors: const [],
          from: 0,
        ),
      ];
    late Store store;
    var starts = 0;
    Future<void> start() async {
      node.core = _Run(node);
      store = Store(node.core, clientId: 'start-${++starts}');
      node.show();
      await store.flushDrafts();
      node.show();
      await store.flushChannelPreferences();
    }

    await start();
    addTearDown(() => store.dispose());
    var font = true, media = true, hidden = false;
    var sound = true, words = true;
    String? chat;
    final damaged = <List<int>>[];
    int? wreckedAt;
    bool wrecked() =>
        damaged.isNotEmpty && identical(node.settings, damaged.last);
    // What a later version has saved. It can have the hidden notes in a form
    // of its own.
    var later = <String, Object?>{};
    // Nothing asks this process before it ends.
    Future<void> end() async {
      await store.flushChannelPreferences();
      (node.core as _Run).dead = true;
      store.dispose();
    }

    // The last step is always a restart.
    for (var i = tc.draw(integers(min: 1, max: 20)); i >= 0; i--) {
      final scope = store.state.channelScope;
      final before = starts;
      switch (i == 0 ? 5 : tc.draw(integers(min: 0, max: 9))) {
        case 0:
          font = tc.draw(booleans());
          store.dispatch(SetChatFont(scope, variableWidth: font));
        case 1:
          media = tc.draw(booleans());
          store.dispatch(SetExternalMedia(scope, media));
        case 8:
          sound = !sound;
          store.dispatch(SetMessageAlerts(scope, sound: sound));
        case 9:
          words = !words;
          store.dispatch(SetMessageAlerts(scope, text: words));
        case 2:
          hidden = !hidden;
          store.dispatch(ToggleChannelOption(scope, 'notes', NoteOption.hide));
        case 3:
          final next = tc.draw(sampled([_chat, other]));
          store.dispatch(SelectChat(chat = next));
        case 4:
          await store.close();
          await start();
        case 5:
          await end();
          await start();
        case 6:
          await end();
          final text = tc.draw(
            sampled([
              utf8.encode('damaged'),
              utf8.encode('["not", "ours"]'),
              [0xff, 0xfe],
            ]),
          );
          // This test itself has taken the text before away.
          if (wrecked()) damaged.removeLast();
          damaged.add(node.settings = [...text]);
          await start();
          (font, media, hidden, chat) = (true, true, false, null);
          (sound, words) = (true, true);
          later = {};
        case _:
          if (wrecked()) continue;
          await end();
          final saved = switch (node.settings) {
            final text? =>
              jsonDecode(utf8.decode(text)) as Map<String, Object?>,
            null => <String, Object?>{},
          };
          later = {
            ...later,
            'extra': {'later': i},
            if (tc.draw(booleans())) 'hiddenNotes': {'later': i},
          };
          saved
            ..remove('dimmed')
            ..addAll(later);
          font = saved['variableWidth'] == true;
          node.settings = utf8.encode(jsonEncode(saved));
          await start();
      }
      // It is said again until something is saved.
      if (starts > before && wrecked()) wreckedAt = starts;
      if (starts > before && later.containsKey('hiddenNotes')) hidden = false;
      expect(
        store.channelError,
        starts == wreckedAt ? contains('cannot be read') : isNull,
      );
      final kept = store.state.channelPrefs;
      expect((kept.variableWidth, kept.externalMedia), (font, media));
      expect((kept.messageSound, kept.messageText), (sound, words));
      expect(kept.hiddenNotes, hidden ? {'notes'} : isEmpty);
      if (starts > 1 && chat != null && store.state.activeChat == null) {
        expect(kept.lastChat, chat);
        expect(store.initialNetworkChat, chat);
      }
      expect([...node.aside, node.settings], containsAll(damaged));
      if (later.isNotEmpty) {
        final saved = jsonDecode(utf8.decode(node.settings!)) as Map;
        for (final MapEntry(:key, :value) in later.entries) {
          expect(saved[key], value);
        }
      }
    }
    if (wrecked()) {
      // One change is enough to save again.
      store.dispatch(
        SetChatFont(store.state.channelScope, variableWidth: false),
      );
      await store.flushChannelPreferences();
      expect(wrecked(), isFalse);
      expect(node.aside, damaged);
    }
  });

  testWidgets('what the message field takes while the window closes is kept', (
    tester,
  ) async {
    const window = MethodChannel('lalia/window');
    final messenger = tester.binding.defaultBinaryMessenger;
    messenger.setMockMethodCallHandler(window, (_) async => null);
    addTearDown(() => messenger.setMockMethodCallHandler(window, null));
    await checkProperty((tc) async {
      final node = _Node();
      node.core = _Run(node);
      final store = Store(node.core, clientId: 'a');
      await tester.pumpWidget(LaliaApp(key: UniqueKey(), store: store));
      node.show();
      store.dispatch(SelectChat(_chat));
      await store.flushDrafts();
      node.show();
      await tester.pump();
      await tester.showKeyboard(find.byType(EditableText).last);
      var taken = '';
      void type() {
        // Without a field the letter goes nowhere, and the person sees that.
        if (!tester.testTextInput.hasAnyClients) return;
        final field = tester.state<EditableTextState>(
          find.byType(EditableText).last,
        );
        final letter = String.fromCharCode(0x61 + taken.length);
        taken += letter;
        final text = field.textEditingValue.text + letter;
        tester.testTextInput.updateEditingValue(
          TextEditingValue(
            text: text,
            selection: TextSelection.collapsed(offset: text.length),
          ),
        );
      }

      type();
      Future<String> close() async {
        const channel = SystemChannels.platform;
        String? done;
        unawaited(
          messenger
              .handlePlatformMessage(
                channel.name,
                channel.codec.encodeMethodCall(
                  const MethodCall('System.requestAppExit'),
                ),
                null,
              )
              .then((answer) {
                final got = channel.codec.decodeEnvelope(answer!) as Map;
                done = got['response'] as String;
              }),
        );
        for (var i = tc.draw(integers(min: 0, max: 20)); i > 0; i--) {
          switch (tc.draw(integers(min: 0, max: 3))) {
            case 0:
              type();
            case 1:
              await tester.sendKeyEvent(LogicalKeyboardKey.enter);
            case 2:
              await tester.pump();
            case _:
              await null;
          }
        }
        // Texts are written after a short while.
        while (done == null) {
          await tester.pump(const Duration(seconds: 1));
          if (done == null) {
            expect(find.text('Saving before closing…'), findsOneWidget);
          }
        }
        return done!;
      }

      void kept() {
        final texts = [
          ...node.posts.values,
          for (final list in node.drafts.values)
            for (final d in list) d.text,
        ].join();
        expect((texts.split('')..sort()).join(), taken);
      }

      final run = node.core as _Run..saves = tc.draw(booleans());
      if (await close() == 'cancel') {
        expect(run.saves, isFalse);
        await tester.pump();
        expect(find.textContaining('No answer.'), findsOneWidget);
        // The person can go on, and the next close is not held up.
        type();
        run.saves = true;
        expect(await close(), 'exit');
      }
      kept();
      await tester.pumpWidget(const SizedBox());
    });
  });

  testWidgets('the message field asks what the changed text is', (
    tester,
  ) async {
    await tester.runAsync(loadFontsForPictures);
    final node = _Node();
    final store = Store(node.core, clientId: 'a');
    node.show();
    await tester.pumpWidget(LaliaApp(store: store));
    store.dispatch(SelectChat(_chat));
    store.dispatch(DraftChanged(_chat, 'See you at 7', 0, 0));
    await tester.pump();
    node.core.sent.clear();
    store.dispatch(Submit(_chat, nowMs: 1));
    node.handle(saves: true, answers: false);
    store.dispatch(DraftChanged(_chat, 'See you at 8', 0, 0));
    store.dispatch(Submit(_chat, nowMs: 2));
    node.handle(saves: true, answers: true);
    await tester.pumpAndSettle();
    expect(find.textContaining('“See you at 7”'), findsOneWidget);
    expect(find.text('Change that message'), findsOneWidget);
    expect(store.state.canSubmit(_chat), isFalse);
    await tester.runAsync(() => picture(tester, 'already-sent'));
    await tester.tap(find.text('Send as a new message'));
    node.handle(saves: true, answers: true);
    await tester.pumpAndSettle();
    expect(node.posts.values, ['See you at 7', 'See you at 8']);
    expect(find.text('Send as a new message'), findsNothing);
  });
}
