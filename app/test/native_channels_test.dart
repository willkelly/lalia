import 'dart:convert';

import 'package:flutter/gestures.dart' show PointerDeviceKind, kSecondaryButton;
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:hegeltest_flutter/hegeltest_flutter.dart';
import 'package:lalia/core/protocol.dart';
import 'package:lalia/core/reference_core.dart';
import 'package:lalia/ui/model.dart';

import 'support/app.dart';
import 'support/hegel.dart';
import 'support/wire.dart';

final _id = '#native-${'1' * 64}';
final _chat = Chat(id: _id, name: '#studio', kind: 'channel', encrypted: true);
final _other = '#native-${'2' * 64}';

CoreSnapshot _view(
  int rev, {
  int? seq,
  bool enabled = true,
  bool listed = false,
  bool created = false,
  bool paused = false,
  String? error,
  String? before,
  String? searchKey,
  bool incoming = false,
  Row? echo,
}) => CoreSnapshot(
  Snapshot.fromJson({
    'rev': rev,
    'seq': ?seq,
    'error': ?error,
    'network_id': 'a' * 64,
    'local_endpoint': 'b' * 64,
    'network_member_count': 3,
    'routes': <String, Object?>{},
    if (paused) 'network_read_only': 'Update Lalia to keep sending.',
    if (enabled) 'native_channels': true,
    if (created) 'created_channel': _id,
    'default_chat': '#general',
    'chats': [
      generalChannel.toJson(),
      safeChannel.toJson(),
      if (before != null)
        {
          'id': _other,
          'name': before,
          'kind': 'channel',
          'encrypted': true,
          'search_key': ?searchKey,
        },
      if (listed) _chat.toJson(),
    ],
    'online': false,
    'rows': [
      ?echo?.toJson(),
      if (incoming)
        Row(
          chat: _id,
          author: 'c' * 64,
          eventId: 'd' * 64,
          id: 'incoming',
          text: 'Hi',
          status: 'received',
        ).toJson(),
    ],
  }),
);

void main() {
  property('search aliases reveal a channel but never choose it', (tc) {
    var s = UiState(clientId: 'test');
    void apply(UiEvent event) => s = step(s, event).state;
    final (name, key) = tc.draw(
      sampled([
        ('#oﬃce', '#office'),
        ('#Cafe\u0301', '#café'),
        ('#Ｓtudio', '#studio'),
      ]),
    );
    final query = tc.draw(booleans()) ? key : key.substring(1);
    apply(_view(1, before: name, searchKey: key));
    apply(const SelectChat('#general'));
    apply(const OpenPicker());
    apply(PickerQuery(query));
    expect(s.pickerMatches.single.name, name);
    apply(const PickerChoose());
    expect(s.activeChat, '#general');
    expect(s.dialog, isA<PickerDialog>());
    if (tc.draw(booleans())) {
      apply(_view(2));
      apply(PickerChoose(chat: _other));
      expect(s.activeChat, '#general');
    } else {
      apply(PickerChoose(chat: _other));
      expect(s.activeChat, _other);
    }
  });

  property('only the live creation receipt can consume the retry ID', (tc) {
    var s = UiState(clientId: 'test');
    var rev = 0;
    SendCommand? apply(UiEvent event) {
      final result = step(s, event);
      s = result.state;
      return result.effects.whereType<SendCommand>().singleOrNull;
    }

    apply(_view(++rev));
    apply(const SelectChat('#general'));
    apply(const OpenNewChannel());
    apply(const ChannelNameChanged('studio'));
    final original = apply(const CreateChannel())!;
    var request = original;
    final attempts = tc.draw(integers(min: 1, max: 5));
    for (var i = 0; i < attempts; i++) {
      final hidden = tc.draw(booleans());
      if (hidden) apply(const Escape());
      final answer = _view(
        ++rev,
        seq: request.seq,
        error: tc.draw(booleans()) ? 'Try again' : null,
      );
      if (tc.draw(booleans())) apply(_view(++rev, listed: true));
      apply(answer);
      expect(s.activeChat, '#general');
      if (hidden) {
        expect(s.lastError, contains('Channel creation'));
        apply(const OpenNewChannel());
      }
      // Seeing a refusal doesn't settle a possibly signed creation.
      apply(const Escape());
      apply(const OpenNewChannel());
      apply(const ChannelNameChanged(' studio '));
      final next = apply(const CreateChannel())!;
      expect(next.seq, greaterThan(request.seq));
      expect(next.command.args, original.command.args);
      request = next;
      apply(answer);
      apply(const ChannelNameChanged('different'));
      expect(apply(const CreateChannel()), isNull);
    }
    final hidden = tc.draw(booleans());
    if (hidden) apply(const Escape());
    apply(_view(++rev, seq: request.seq, listed: true, created: true));
    expect(s.activeChat, hidden ? '#general' : _id);
    expect(s.dialog, isNull);
    expect(s.lastError, isNull);
    apply(const OpenNewChannel());
    apply(const ChannelNameChanged('studio'));
    final fresh = apply(const CreateChannel())!;
    expect(fresh.command.args['id'], isNot(original.command.args['id']));
  });

  property('the dialogs follow the roster through refusals and lost answers', (
    tc,
  ) {
    // The table of the writer in doc/design/membership.md.
    final roster = <String, ({String name, bool archived})>{};
    final reported = <String>{};
    String made(String action) => nativeChannelId(
      utf8
          .encode(action)
          .fold(7, (h, b) => (h * 31 + b) & 0xffffffff)
          .toRadixString(16)
          .padLeft(64, '0'),
    );
    ({String? error, String? created, String? spent}) core(Command c) {
      const ok = (error: null, created: null, spent: null);
      final args = c.args;
      if (c.op == 'create_channel') {
        final id = made(args['id']! as String);
        final name = args['name']! as String;
        final now = roster.putIfAbsent(id, () => (name: name, archived: false));
        return now.name == name
            ? (error: null, created: id, spent: null)
            : (error: 'made ${now.name} before', created: null, spent: id);
      }
      final id = args['chat']! as String;
      final now = roster[id]!;
      if (c.op == 'archive_channel') {
        roster[id] = (name: now.name, archived: args['archived']! as bool);
        return ok;
      }
      final to = args['to']! as String;
      if (now.name == to) return ok;
      if (now.name != args['from']) {
        return (error: 'now called ${now.name}', created: null, spent: null);
      }
      roster[id] = (name: to, archived: now.archived);
      return ok;
    }

    var s = UiState(clientId: 'test');
    var rev = 0;
    final windows = {'#general'};
    CoreSnapshot view({
      int? seq,
      String? error,
      bool refused = false,
      String? created,
      String? spent,
    }) => CoreSnapshot(
      Snapshot(
        rev: ++rev,
        seq: seq,
        error: error,
        online: true,
        networkId: 'a' * 64,
        localEndpoint: 'b' * 64,
        extensions: {
          'native_channels': true,
          'manages_channels': true,
          'renames_channels': true,
          'chat_windows': true,
          'timeline_bounds': {for (final id in windows) id: const {}},
          if (refused) 'refused': true,
          'created_channel': ?created,
          'already_sent': ?spent,
        },
        chats: [
          generalChannel,
          for (final MapEntry(:key, :value) in roster.entries)
            Chat(
              id: key,
              name: value.name,
              kind: 'channel',
              encrypted: true,
              archived: value.archived,
            ),
        ],
        rows: const [],
      ),
    );
    final waiting = <SendCommand>[];
    final stops = <SendCommand>[];
    void apply(UiEvent event) {
      final result = step(s, event);
      s = result.state;
      for (final sent in result.effects.whereType<SendCommand>()) {
        if (sent.command.op != 'snapshot') continue;
        final id = sent.command.args['chat']! as String;
        expect(windows.add(id), isTrue, reason: 'asked for once');
      }
      // The core sends the messages of no other chat.
      expect(windows, containsAll(s.visibleItems.map((item) => item.chat)));
      for (final sent in result.effects.whereType<SendCommand>()) {
        final op = sent.command.op;
        if (op.endsWith('_channel')) {
          (op == 'stop_channel' ? stops : waiting).add(sent);
        }
      }
    }

    final names = sampled(['tea', '#1 fans', 'General']);
    apply(view());
    apply(const SelectChat('#general'));
    var lost = 0;

    /// With a [fault], the core may have done it all the same.
    void answer({String? fault, bool done = true, int at = 0}) {
      final sent = waiting.removeAt(at);
      final create = sent.command.op == 'create_channel';
      final before = roster.length;
      final asked = s.dialog, title = s.title;
      final result = done
          ? core(sent.command)
          : (error: null, created: null, spent: null);
      if (fault != null) {
        lost += roster.length - before;
        apply(view(seq: sent.seq, error: fault));
      } else {
        apply(
          view(
            seq: sent.seq,
            error: result.error,
            refused: result.error != null,
            created: result.created,
            spent: result.spent,
          ),
        );
        if (create) reported.add(result.created ?? result.spent!);
      }
      final error = fault ?? result.error;
      if (error == null) return;
      if (title != null && title.sent == sent.seq && s.title == null) {
        // The answer was lost, but the list shows the name that was asked for.
        expect(fault, isNotNull);
        expect(s.chat(title.chat)!.name, sent.command.args['to']);
        return;
      }
      // Where it was asked, or above the chat if that is closed.
      final shown = switch (asked) {
        _ when title?.sent == sent.seq => s.title!.error,
        NewChannelDialog() when create => s.creation.error,
        ChannelDialog(sent: final seq) when seq == sent.seq =>
          (s.dialog! as ChannelDialog).error,
        _ => s.lastError,
      };
      // With an unanswered try, a new name in the roster tells us more
      // than the error. A first, definite refusal keeps the core's words.
      if (title != null && title.sent == sent.seq) {
        final now = roster[title.chat]!.name;
        if (now != title.name && (fault != null || title.tried.isNotEmpty)) {
          expect(
            shown,
            title.tried.contains(now)
                ? '“$now” was saved after all. Press Enter to change it.'
                : 'Somebody has renamed this channel to “$now”.',
          );
          return;
        }
      }
      expect(shown, contains(error), reason: 'every refusal is shown');
    }

    for (var i = tc.draw(integers(min: 1, max: 40)); i > 0; i--) {
      switch (tc.draw(integers(min: 0, max: 11))) {
        case 0:
          apply(const OpenNewChannel());
        case 1 || 2:
          final name = tc.draw(names);
          apply(ChannelNameChanged(name));
          apply(ChannelRenamed(name));
        case 3 || 4:
          apply(const CreateChannel());
          apply(const SaveChannel());
          apply(const SaveTitle());
        case 5:
          if (waiting.isEmpty) break;
          answer(fault: tc.draw(booleans()) ? 'disk error' : null);
        case 6:
          apply(const Escape());
        case 7:
          if (roster.isEmpty) break;
          final id = tc.draw(sampled(roster.keys.toList()));
          apply(
            tc.draw(booleans())
                ? EditTitle(id)
                : OpenChannel(id, archive: tc.draw(booleans())),
          );
        case 8:
          // Somebody else is faster.
          if (roster.isNotEmpty) {
            final id = tc.draw(sampled(roster.keys.toList()));
            roster[id] = (name: tc.draw(names), archived: tc.draw(booleans()));
          }
        case 9:
          final id = tc.draw(sampled(['#general', ...roster.keys]));
          apply(SelectChat(id, beside: tc.draw(booleans())));
        case 10:
          // The service does not answer, and the person stops waiting.
          final asked = s.channelSent;
          apply(const StopChannel());
          expect([for (final e in stops) e.command.args['seq']], [?asked]);
          if (asked == null) break;
          answer(
            fault: 'Stopped. ',
            done: tc.draw(booleans()),
            at: waiting.indexWhere((e) => e.seq == asked),
          );
          expect(s.channelSent, isNull, reason: 'the dialog can go on');
          apply(view(seq: stops.removeLast().seq));
          expect(s.lastError, isNot(contains('Stopped. ')), reason: 'once');
        default:
          apply(view());
      }
      // A closed dialog can leave one command of each kind on its way.
      expect(
        waiting.where((e) => e.command.op == 'create_channel').length,
        lessThan(2),
      );
      final shown = {for (final c in s.core.chats) c.id: c};
      if (s.title case final title? when title.sent == null) {
        expect(title.name, shown[title.chat]!.name, reason: 'the present name');
      }
      for (final c in shown.values.where((c) => c.archived)) {
        expect(s.primary.map((p) => p.id), isNot(contains(c.id)));
        expect(s.canSendText(c.id), isFalse);
      }
      for (final c in shown.values.where((c) => !c.archived)) {
        expect(s.canSendText(c.id), isTrue);
      }
      expect(
        {for (final c in s.sidebarOrder) c.id},
        shown.keys.toSet(),
        reason: 'every channel is in the list',
      );
    }
    while (waiting.isNotEmpty) {
      answer();
    }
    // At most the last try is still open. Every other channel was reported,
    // so a lost answer never leaves a second one without a word.
    expect(roster.keys.toSet().difference(reported).length, lessThan(2));
    if (lost == 0) expect(roster.keys.toSet(), reported);
  });

  test('each device gets the buttons of what it may do', () {
    UiState state(Map<String, Object?> extensions) => step(
      UiState(clientId: 'test'),
      CoreSnapshot(
        Snapshot(
          rev: 1,
          online: true,
          networkId: 'a' * 64,
          localEndpoint: 'b' * 64,
          extensions: {'native_channels': true, ...extensions},
          chats: [generalChannel, _chat],
          rows: const [],
        ),
      ),
    ).state;
    final member = state({'manages_channels': false, 'renames_channels': true});
    expect(member.canCreateChannel, isFalse);
    expect(member.canChangeChannel(_id), isFalse);
    expect(member.canRenameChannel(_id), isTrue);
    expect(member.canRenameChannel('#general'), isTrue);
    expect(member.canSendText(_id), isTrue);
    final founder = state({'manages_channels': true, 'renames_channels': true});
    expect(founder.canCreateChannel, isTrue);
    expect(founder.canChangeChannel(_id), isTrue);
    expect(founder.canChangeChannel('#general'), isFalse);
    expect(founder.canRenameChannel('#general'), isTrue);
    // Removed, or without anybody who signs.
    final removed = state({
      'manages_channels': false,
      'renames_channels': false,
    });
    expect(removed.canRenameChannel(_id), isFalse);
    // The older core only makes channels.
    final older = state({});
    expect(older.canCreateChannel, isTrue);
    expect(older.canChangeChannel(_id), isFalse);
    expect(older.canRenameChannel(_id), isFalse);
  });

  for (final manages in [false, true]) {
    testWidgets(
      '${manages ? 'an admin' : 'a member'} renames a channel from its menu',
      (tester) async {
        final wire = Wire(ReferenceMachine())..hold = true;
        final store = await pumpApp(tester, core: wire);
        store.dispatch(
          CoreSnapshot(
            Snapshot(
              rev: 1,
              online: true,
              networkId: 'a' * 64,
              localEndpoint: 'b' * 64,
              extensions: {
                'native_channels': true,
                'manages_channels': manages,
                'renames_channels': true,
              },
              chats: [generalChannel, _chat],
              rows: const [],
            ),
          ),
        );
        await tester.pumpAndSettle();
        Future<void> menu(String chat) async {
          await tester.tap(byId('chat:$chat'), buttons: kSecondaryButton);
          await tester.pumpAndSettle();
        }

        await menu(_id);
        expect(
          find.text('Archive channel'),
          manages ? findsOneWidget : findsNothing,
        );
        await tester.tapAt(Offset.zero);
        await tester.pumpAndSettle();
        await menu('#general');
        expect(find.text('Archive channel'), findsNothing);
        await click(tester, find.text('Rename channel'));
        await tester.pumpAndSettle();
        tester.testTextInput.enterText(' #1 fans of General ');
        await tester.pump();
        await click(tester, byHint('Save name'));
        final sent = wire.ops('rename_channel').single;
        expect(sent['chat'], '#general');
        expect(sent['from'], 'General');
        expect(sent['to'], '#1 fans of General');
      },
    );
  }

  for (final rename in [false, true]) {
    testWidgets(
      'Enter tries again after "Stop" (${rename ? 'rename' : 'create'})',
      variant: TargetPlatformVariant.desktop(),
      (tester) async {
        final wire = Wire(ReferenceMachine())..hold = true;
        final store = await pumpApp(tester, core: wire);
        void view(int rev, {int? seq, String? error}) => store.dispatch(
          CoreSnapshot(
            Snapshot(
              rev: rev,
              seq: seq,
              error: error,
              online: true,
              networkId: 'a' * 64,
              localEndpoint: 'b' * 64,
              extensions: const {
                'native_channels': true,
                'manages_channels': true,
                'renames_channels': true,
              },
              chats: [generalChannel, _chat],
              rows: const [],
            ),
          ),
        );
        view(1);
        await tester.pumpAndSettle();
        if (rename) {
          await tester.tap(byId('chat:$_id'), buttons: kSecondaryButton);
          await tester.pumpAndSettle();
          await click(tester, find.text('Rename channel'));
        } else {
          store.dispatch(const OpenNewChannel());
        }
        await tester.pumpAndSettle();
        tester.testTextInput.enterText('films');
        await tester.pump();
        // What the system makes of Enter in a field that is active.
        Future<void> enter() async {
          await tester.testTextInput.receiveAction(TextInputAction.done);
          await tester.pumpAndSettle();
        }

        final op = rename ? 'rename_channel' : 'create_channel';
        await enter();
        expect(wire.ops(op), hasLength(1));
        await tester.tap(find.text('Stop'), kind: PointerDeviceKind.mouse);
        expect(wire.ops('stop_channel'), hasLength(1));
        view(2, seq: wire.seqs(op).single, error: 'Stopped.');
        await tester.pumpAndSettle();
        expect(find.text('Stop'), findsNothing);
        await enter();
        expect(wire.ops(op), hasLength(2));
      },
    );
  }

  test('a General echo cannot acknowledge or redirect a native submission', () {
    var s = UiState(clientId: 'test');
    void apply(UiEvent event) => s = step(s, event).state;
    apply(_view(1, listed: true));
    apply(SelectChat(_id));
    apply(DraftChanged(_id, 'same text', 9, 9));
    apply(Submit(_id));
    final sent = s.pending.entries.single;
    apply(
      _view(
        2,
        listed: true,
        seq: sent.key,
        echo: Row(
          chat: '#general',
          author: localMember,
          id: sent.value.id,
          eventId: 'f' * 64,
          text: 'same text',
          status: 'queued',
        ),
      ),
    );
    expect(s.conv(_id).otherDrafts.single.text, 'same text');
    expect(s.conv('#general').hasDraft, isFalse);
    apply(NextDraft(_id));
    apply(Submit(_id));
    final retry = s.pending.values.single;
    expect(retry.chat, _id);
    expect(retry.id, isNot(sent.value.id));
  });

  test('only a name that cannot be sent is refused before sending', () {
    var s = UiState(clientId: 'test');
    List<SendCommand> apply(UiEvent event) {
      final result = step(s, event);
      s = result.state;
      return result.effects.whereType<SendCommand>().toList();
    }

    apply(_view(1));
    apply(const OpenNewChannel());
    for (final name in ['', ' ', 'a\ud800']) {
      apply(ChannelNameChanged(name));
      expect(apply(const CreateChannel()), isEmpty);
      expect(s.dialog, isA<NewChannelDialog>());
      expect(s.creation.error, isNotNull);
    }
    // The core has the rule for the others, and says it.
    for (final name in [
      '#',
      '##two',
      'General',
      'Ｇeneral',
      'Ｓafe　Mode',
      'ｄiscord-12',
      'ＮＡＴＩＶＥ－1',
      '＃name',
      '＠name',
      '#safe mode',
      '@name',
      'discord-12',
      'NATIVE-1',
      'hi\nthere',
      'a\u2069b',
      'é' * 500,
    ]) {
      var s = step(UiState(clientId: 'test'), _view(1)).state;
      s = step(s, const OpenNewChannel()).state;
      s = step(s, ChannelNameChanged(name)).state;
      final sent = step(s, const CreateChannel()).effects;
      final command = sent.whereType<SendCommand>().single.command;
      expect(command.args['name'], name);
    }
  });

  test(
    'a withdrawn native channel does not accumulate duplicate unread messages',
    () {
      var s = UiState(clientId: 'test');
      for (final (event, count) in [
        (_view(1, listed: true), 0),
        (_view(2, listed: true, incoming: true), 1),
        (_view(3), 0),
        (_view(4, listed: true, incoming: true), 1),
      ]) {
        s = step(s, event).state;
        expect(s.conv(_id).unread, count);
      }
    },
  );

  testWidgets(
    'duplicate warning follows live titles without blocking creation',
    (tester) async {
      final wire = Wire(ReferenceMachine())..hold = true;
      final store = await pumpApp(tester, core: wire);
      store.dispatch(_view(1, before: '#studio-planning'));
      store.dispatch(const OpenNewChannel());
      await tester.pumpAndSettle();
      tester.testTextInput.enterText(' #Ｓtudio ');
      await tester.pump();
      final warning = find.textContaining('A channel already has this name');
      expect(warning, findsNothing);
      store.dispatch(_view(2, listed: true));
      await tester.pump();
      expect(warning, findsOneWidget);
      tester.testTextInput.enterText('Studios');
      await tester.pump();
      expect(warning, findsNothing);
      store.dispatch(_view(4, before: '#Cafe\u0301', searchKey: '#café'));
      for (final name in ['Cafe\u0301', 'Café']) {
        tester.testTextInput.enterText(name);
        await tester.pump();
        expect(warning, findsOneWidget);
      }
      store.dispatch(_view(5, listed: true));
      tester.testTextInput.enterText('Ｓtudio');
      await tester.pump();
      await click(tester, find.text('Create'));
      expect(wire.ops('create_channel').single['name'], 'Ｓtudio');
    },
  );

  testWidgets('a live directory update cannot retarget a tap or picker Enter', (
    tester,
  ) async {
    final wire = Wire(ReferenceMachine())..hold = true;
    final store = await pumpApp(tester, core: wire);
    store.dispatch(_view(1, listed: true));
    store.dispatch(const SelectChat('#general'));
    await tester.pumpAndSettle();
    final tap = await tester.startGesture(tester.getCenter(byId('chat:$_id')));
    store.dispatch(_view(2, before: '#studio-planning', listed: true));
    await tester.pump();
    await tap.up();
    await tester.pumpAndSettle();
    expect(store.state.activeChat, isNot(_other));
    store.dispatch(const SelectChat('#general'));
    store.dispatch(const OpenPicker());
    store.dispatch(const PickerQuery('#studio'));
    expect(store.state.pickerMatches.first.id, _id);
    store.dispatch(_view(3, before: '#studio'));
    store.dispatch(const PickerChoose());
    expect(store.state.activeChat, '#general');
    expect(store.state.dialog, isA<PickerDialog>());
    store.dispatch(_view(4, before: '#studio', listed: true));
    store.dispatch(const PickerQuery('studio'));
    store.dispatch(const PickerChoose());
    expect(store.state.dialog, isA<PickerDialog>());
    store.dispatch(PickerChoose(chat: _other));
    expect(store.state.activeChat, _other);
    await tester.pumpAndSettle();
  });

  testWidgets(
    'create selects only the receipt’s channel and keeps the original draft',
    (tester) async {
      final wire = Wire(ReferenceMachine())..hold = true;
      final store = await pumpApp(tester, core: wire);
      store.dispatch(_view(1));
      store.dispatch(const SelectChat('#general'));
      await tester.pumpAndSettle();
      tester.testTextInput.enterText('keep here');
      await tester.pump();
      await click(tester, byId('new-channel'));
      await tester.pumpAndSettle();
      expect(find.bySemanticsLabel('Channel name'), findsOneWidget);
      tester.testTextInput.enterText('#studio');
      await tester.pump();
      await tester.testTextInput.receiveAction(TextInputAction.done);
      await tester.pump();
      store.dispatch(const CreateChannel());
      final request = wire.ops('create_channel').single;
      expect(request['name'], '#studio');
      expect(wire.ops('submit'), isEmpty);
      // A push and a similarly named channel are not command receipts.
      store.dispatch(_view(3, listed: true));
      expect(store.state.activeChat, '#general');
      expect(store.state.dialog, isA<NewChannelDialog>());
      store.dispatch(
        _view(
          2,
          listed: true,
          created: true,
          seq: wire.seqs('create_channel').single,
        ),
      );
      await tester.pumpAndSettle();
      expect(store.state.activeChat, _id);
      expect(typingIn(tester), [_id]);
      expect(store.state.conv('#general').draft, 'keep here');
      expect(textIn('destination:$_id', '#studio'), findsOneWidget);
      expect(byId('members:$_id'), findsOneWidget);
      expect(store.state.canAttachIn(_id), isFalse);
      expect(store.state.canShare(_id), isFalse);
      tester.testTextInput.enterText('message');
      await tester.sendKeyEvent(LogicalKeyboardKey.enter);
      expect(wire.ops('submit').single['chat'], _id);
      expect(wire.ops('submit').single['text'], 'message');
    },
  );

  testWidgets(
    'refusal preserves the name and retry ID; closing never steals focus',
    (tester) async {
      final wire = Wire(ReferenceMachine())..hold = true;
      final store = await pumpApp(tester, core: wire);
      store.dispatch(_view(1, enabled: false));
      store.dispatch(const SelectChat('#general'));
      store.dispatch(const OpenNewChannel());
      expect(store.state.dialog, isNull);
      store.dispatch(_view(2));
      store.dispatch(const OpenNewChannel());
      await tester.pumpAndSettle();
      tester.testTextInput.enterText('studio');
      await tester.pump();
      store.dispatch(_view(3, paused: true));
      store.dispatch(const CreateChannel());
      expect(wire.ops('create_channel'), isEmpty);
      store.dispatch(_view(4));
      store.dispatch(const CreateChannel());
      store.dispatch(
        _view(5, error: 'Try again', seq: wire.seqs('create_channel').single),
      );
      await tester.pumpAndSettle();
      expect(find.text('Try again'), findsOneWidget);
      expect(find.text('studio'), findsOneWidget);
      tester.testTextInput.enterText(' #studio ');
      await tester.pump();
      await click(tester, find.text('Create'));
      final ops = wire.ops('create_channel');
      expect(ops, hasLength(2));
      expect(ops.last['id'], ops.first['id']);
      store.dispatch(const Escape());
      await tester.pumpAndSettle();
      store.dispatch(const OpenNewChannel());
      await tester.pumpAndSettle();
      expect(find.text(' #studio '), findsOneWidget);
      expect(find.text('Creating…'), findsOneWidget);
      store.dispatch(const CreateChannel());
      expect(wire.ops('create_channel'), hasLength(2));
      store.dispatch(const Escape());
      store.dispatch(
        _view(
          6,
          listed: true,
          created: true,
          seq: wire.seqs('create_channel').last,
        ),
      );
      await tester.pumpAndSettle();
      expect(store.state.activeChat, '#general');
      expect(typingIn(tester), ['#general']);
    },
  );

  testWidgets(
    'a delayed refusal after dismissal keeps the name and exact retry',
    (tester) async {
      final wire = Wire(ReferenceMachine())..hold = true;
      final store = await pumpApp(tester, core: wire);
      store.dispatch(_view(1));
      store.dispatch(const SelectChat('#general'));
      store.dispatch(const OpenNewChannel());
      store.dispatch(const ChannelNameChanged('studio'));
      store.dispatch(const CreateChannel());
      store.dispatch(const Escape());
      store.dispatch(
        _view(2, seq: wire.seqs('create_channel').single, error: 'Try again'),
      );
      await tester.pumpAndSettle();
      expect(store.state.dialog, isNull);
      expect(store.state.lastError, contains('Try again'));
      expect(typingIn(tester), ['#general']);
      store.dispatch(const OpenNewChannel());
      await tester.pumpAndSettle();
      expect(find.text('studio'), findsOneWidget);
      expect(find.text('Try again'), findsOneWidget);
      await click(tester, find.text('Create'));
      final ops = wire.ops('create_channel');
      expect(ops, hasLength(2));
      expect(ops.last['id'], ops.first['id']);
      store.dispatch(const CoreStopped('Connection ended.'));
      await tester.pumpAndSettle();
      expect(find.text('Creating…'), findsNothing);
      expect(find.text('studio'), findsOneWidget);
      expect(store.state.canCreateChannel, isFalse);
      store.dispatch(const CreateChannel());
      expect(wire.ops('create_channel'), hasLength(2));
    },
  );

  property('new channels and reordering never displace numbered shortcuts', (
    tc,
  ) {
    final count = tc.draw(integers(min: primaryChannels + 1, max: 24));
    final extra = tc.draw(integers(min: 1, max: 10));
    final shift = tc.draw(integers(min: 0, max: count - 1));
    final chats = [
      for (var n = 0; n < count + extra; n++)
        Chat(
          id: '#native-${n.toRadixString(16).padLeft(64, '0')}',
          name: '#room $n',
          kind: 'channel',
          encrypted: true,
        ),
    ];
    var s = UiState(clientId: 'test');
    void install(int rev, Iterable<Chat> order) {
      s = step(
        s,
        CoreSnapshot(
          Snapshot(
            rev: rev,
            online: false,
            networkId: 'a' * 64,
            localEndpoint: 'b' * 64,
            extensions: const {'native_channels': true},
            chats: [generalChannel, safeChannel, ...order],
            rows: const [],
          ),
        ),
      ).state;
    }

    final initial = chats.take(count).toList();
    install(1, initial);
    final shown = s.primary.map((c) => c.id).toList();
    final numbers = Map.of(s.numbers);
    install(2, [
      ...chats.skip(count),
      ...initial.skip(shift),
      ...initial.take(shift),
    ]);
    expect(s.primary.map((c) => c.id), shown);
    final shortcuts = s.sidebarOrder.map((c) => s.numbers[c.id]!).toList();
    expect(shortcuts, orderedEquals(shortcuts.toList()..sort()));
    expect(shortcuts.toSet(), hasLength(chats.length + 2));
    for (final e in numbers.entries) {
      expect(s.numbers[e.key], e.value);
    }
    final newest = chats.last.id;
    s = step(s, SelectChat(newest)).state;
    expect(s.activeChat, newest);
    expect(s.moreExpanded, isTrue);
  });

  testWidgets(
    'withdrawing a channel preserves only the addressed local draft',
    (tester) async {
      final wire = Wire(ReferenceMachine())..hold = true;
      final store = await pumpApp(tester, core: wire);
      store.dispatch(_view(1, listed: true));
      store.dispatch(SelectChat(_id));
      await tester.pumpAndSettle();
      tester.testTextInput.enterText('local only');
      store.dispatch(_view(2));
      await tester.pumpAndSettle();
      expect(store.state.name(_id), 'Unavailable conversation');
      expect(store.state.activeChat, _id);
      expect(
        find.text('Conversation unavailable. Your draft stays here.'),
        findsOneWidget,
      );
      expect(byHint('Conversation unavailable. Draft only.'), findsOneWidget);
      await tester.sendKeyEvent(LogicalKeyboardKey.enter);
      expect(wire.ops('submit'), isEmpty);
      expect(store.state.conv(_id).draft, 'local only');
      store.dispatch(_view(3, listed: true));
      await tester.pumpAndSettle();
      expect(store.state.name(_id), '#studio');
      expect(store.state.conv(_id).draft, 'local only');
      expect(store.state.canSubmit(_id), isTrue);
    },
  );
}
