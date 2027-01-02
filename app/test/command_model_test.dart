import 'package:flutter_test/flutter_test.dart';
import 'package:hegeltest_flutter/hegeltest_flutter.dart';
import 'package:lalia/core/protocol.dart';
import 'package:lalia/ui/model.dart';

import 'support/hegel.dart';

const _general = '#general';
const _dm = '@sam';
const _discord = '#discord-1-2';
const _chats = [
  generalChannel,
  Chat(id: '#dev', name: 'Project Room', kind: 'channel'),
  Chat(id: _dm, name: '@Sam Lee', kind: 'dm'),
  Chat(id: '@mira', name: 'Mira', kind: 'dm'),
];

UiState _open(Snapshot view, [String chat = _general]) {
  var state = UiState(clientId: 'c');
  if (view.commandHistory != null) {
    final start = step(state, Inject(Command.discordChannels(const [])));
    state = start.state;
    view = Snapshot.fromJson({
      ...view.toJson(),
      'seq': start.effects.whereType<SendCommand>().single.seq,
    });
  }
  final initial = step(state, CoreSnapshot(view)).state;
  return step(initial, SelectChat(chat)).state;
}

const _pair = Snapshot(
  rev: 1,
  online: true,
  chats: _chats,
  rows: [
    Row(chat: _dm, id: 'q', author: 'sam', text: '?', status: 'received'),
    Row(chat: _general, id: 'q', author: 'sam', text: '?', status: 'received'),
  ],
);

const _textOnly = Snapshot(
  rev: 1,
  online: true,
  safeMode: 'text_only',
  chats: [safeChannel, ..._chats],
  rows: [],
);

final _parent = 'e' * 64;
final _network = Snapshot(
  rev: 1,
  online: true,
  networkId: 'a' * 64,
  localEndpoint: 'b' * 64,
  extensions: const {'replies': true},
  chats: const [generalChannel],
  rows: [
    Row(
      chat: _general,
      id: 'q',
      author: 'c' * 64,
      eventId: _parent,
      text: '?',
      status: 'received',
    ),
  ],
);

UiState _paused(String chat) {
  if (chat == '@mira') return _open(_textOnly, chat);
  // Select a real reply before sending pauses. On Discord even a
  // writable DM must not provide a way out of an incoming-only chat.
  final view = Snapshot(
    rev: 2,
    online: true,
    networkId: _network.networkId,
    localEndpoint: _network.localEndpoint,
    networkReadOnly: chat == _general ? 'Sending paused.' : null,
    extensions: const {'replies': true},
    chats: const [
      ..._chats,
      Chat(id: _discord, name: 'News', kind: 'channel', encrypted: true),
    ],
    discordChannels: const {
      _discord: (count: 0, older: null, newer: null, loaded: true),
    },
    rows: _network.rows,
  );
  if (chat == _discord) return _open(view, chat);
  final selected = step(_open(_network), Reply(chat, _parent)).state;
  return step(selected, CoreSnapshot(view)).state;
}

UiState _type(UiState s, String text) {
  final chat = s.activeChat!;
  return step(s, DraftChanged(chat, text, text.length, text.length)).state;
}

Step _submit(UiState s, String text) =>
    step(_type(s, text), Submit(s.activeChat!, nowMs: 123));

UiState _local(UiState s, String text, {bool enabled = true}) {
  final chat = s.activeChat!;
  final typed = _type(s, text);
  expect(typed.canSubmit(chat), enabled, reason: text);
  final result = step(typed, Submit(chat, nowMs: 123));
  // Leaving the mirror may unsubscribe from its Discord window.
  final sends = result.effects.whereType<SendCommand>();
  if (chat == _discord && result.state.activeChat != chat && sends.isNotEmpty) {
    expect(sends.single.command.op, 'snapshot');
    expect(sends.single.command.args, {'discord_channels': []});
  } else {
    expect(sends, isEmpty, reason: text);
  }
  expect(result.state.pending, isEmpty);
  return result.state;
}

String _error(UiState s) {
  expect(s.dialog, isNull);
  final c = s.conv(s.activeChat!);
  return c.commandError ?? fail('Expected inline feedback for ${c.draft}');
}

String _help(UiState s) => switch (s.dialog) {
  StatusDialog(:final message, commandHelp: true) => message,
  _ => fail('Expected local feedback for ${s.conv(s.activeChat!).draft}'),
};

PendingSubmit _post(Step result, String chat, String text, {String? reply}) {
  final send = result.effects.whereType<SendCommand>().single;
  final pending = result.state.pending[send.seq]!;
  expect(send.command.op, 'submit');
  expect(send.command.args, {
    'chat': chat,
    'id': pending.id,
    'text': text,
    'reply': reply,
    'ts': 123,
  });
  expect(pending.chat, chat);
  expect(pending.quote, reply);
  return pending;
}

UiState _refuse(Step sent, {List<Row>? rows}) {
  final s = sent.state;
  return step(
    s,
    CoreSnapshot(
      Snapshot(
        rev: s.core.rev + 1,
        seq: s.pending.keys.single,
        error: 'refused',
        networkId: s.core.networkId,
        localEndpoint: s.core.localEndpoint,
        extensions: const {'replies': true},
        online: true,
        chats: s.core.chats,
        rows: rows ?? s.core.rows,
      ),
    ),
  ).state;
}

// The oracle follows a physical draft through the queue by identity, not
// by the text, request number or current position in the conversation.
class _Copy {
  _Copy(this.text, {this.quote, this.tail = const []});
  String text;
  final String? quote;
  final List<Object?> tail;
}

void main() {
  CommandRecipient recipient(
    int id, {
    String word = 'units',
    bool post = false,
  }) => (
    session: BigInt.one,
    chat: _general,
    channel: '00' * 32,
    grant: BigInt.from(id),
    post: post,
    copy: ExtensionCopy(
      requestsRandom: true,
      requestsDate: false,
      cleanup: false,
      requestsPost: post,
      name: 'metric-$id',
      publisher: 'publisher-$id',
      digest: '$id' * 64,
      bytes: 100,
      command: word,
    ),
  );
  final a = recipient(1), b = recipient(2);
  UiState openCommands(List<CommandRecipient> choices) => step(
    _open(_pair),
    const WindowFocusChanged(true),
    recipients: choices,
  ).state;
  Step submit(UiState s) =>
      step(s, Submit(_general, offer: s.offerFor(_general), nowMs: 123));
  UiState answer(UiState s) => step(
    s,
    CardAnswered(s.privateCard!.question, (
      title: 'Result',
      lines: ['/msg Sam private', 'line 2'],
    )),
  ).state;

  test('retry a refused answer once and leave a newer draft alone', () {
    final dice = recipient(3, word: 'roll', post: true);
    final initial = _type(openCommands([dice]), '/roll 4d6');
    final sent = submit(initial).state;
    final question = sent.privateCard!.question;
    expect(question.retry, isFalse);
    expect(submit(sent).state.privateCard!.question, same(question));
    final moved = step(sent, const DraftChanged(_general, '/roll 4d6', 2, 2));
    expect(submit(moved.state).state.privateCard!.question, same(question));
    final posted = CardAnswered(question, null, posted: true);
    expect(step(moved.state, posted).state.conv(_general).draft, isEmpty);
    final retyped = _type(_type(sent, ''), '/roll 4d6');
    expect(step(retyped, posted).state.conv(_general).draft, '/roll 4d6');
    final refused = step(
      sent,
      CardAnswered(question, (
        title: 'Dice',
        lines: ['4d6: 14'],
      ), posted: false),
    ).state;
    final typed = _type(refused, 'new text');
    final press = CloseCommand(
      typed.privateCard!,
      typed.commandEpoch,
      use: true,
    );
    final retry = step(typed, press).state;
    final q = retry.privateCard!.question;
    expect(q.retry, isTrue);
    expect(q.argument, '4d6');
    expect(step(retry, press).state.privateCard!.question, same(q));
    final done = step(retry, CardAnswered(q, null, posted: true)).state;
    expect(done.conv(_general).draft, 'new text');
    expect(done.privateCard, isNull);
    expect(done.commandHistory, isEmpty);
    final success = step(
      sent,
      CardAnswered(question, null, posted: true),
    ).state;
    expect(success.conv(_general).draft, isEmpty);
  });

  test(
    'private results stay with the submitting window until ordinary Send',
    () {
      final first = _type(openCommands([a]), '/units  3 km');
      final sent = submit(first);
      expect(sent.effects.whereType<SendCommand>(), isEmpty);
      expect(sent.state.commandHistory, isEmpty);
      expect(sent.state.privateCard!.question.argument, ' 3 km');
      final other = submit(_type(openCommands([a]), '/units 7 km')).state;
      final blurred = step(sent.state, const WindowFocusChanged(false)).state;
      final second = answer(other);
      final typed = _type(second, 'other text');
      expect(typed.canUseCard(typed.privateCard!), isFalse);
      final ready = answer(blurred);
      final card = ready.privateCard!;
      expect(ready.canUseCard(card), isFalse);
      final back = step(ready, const WindowFocusChanged(true)).state;
      expect(back.canUseCard(card), isTrue);
      final copy = CloseCommand(card, back.commandEpoch, use: true);
      final used = step(back, copy);
      expect(used.effects.whereType<SendCommand>(), isEmpty);
      expect(used.state.privateCard, isNull);
      expect(used.state.conv(_general).draft, '//msg Sam private\nline 2');
      final again = step(used.state, copy).state;
      _post(submit(again), _general, '/msg Sam private\nline 2');
      expect(typed.conv(_general).draft, 'other text');
      expect(typed.commandHistory, isEmpty);
    },
  );

  test(
    'commands require the displayed recipient, current grant and active channel',
    () {
      final start = openCommands([a, b, recipient(3, word: 'msg')]);
      expect(
        _help(_submit(start, '/help units').state),
        contains('publisher-2'),
      );
      expect(
        _help(_submit(start, '/help').state),
        isNot(contains('publisher-3')),
      );
      final typed = _type(start, '/units x');
      expect(typed.commandChoice, isNull);
      expect(submit(typed).state.privateCard, isNull);
      final word = _type(openCommands([a]), '/unit');
      final only = _type(word, '/units x');
      // Any pane may show the choice, but not what is typed on.
      const typing = DraftChanged(_general, '/units x', 8, 8);
      expect(only.commandChoice, a);
      expect(touchedPanes(typing, word, only), isNull);
      expect(touchedPanes(typing, only, _type(only, '/units xy')), {_general});
      final added = step(
        only,
        Submit(_general, offer: only.offerFor(_general)),
        recipients: [a, b],
      ).state;
      expect(added.privateCard, isNull);
      expect(added.commandChoice, isNull);
      expect(_error(added), 'This changed just now. Look again.');
      expect(added.conv(_general).composer, only.conv(_general).composer);
      final choice = step(
        typed,
        ChooseCommand((
          recipient: b,
          text: '/units x',
          epoch: typed.commandEpoch,
        )),
      ).state;
      final press = Submit(_general, offer: choice.offerFor(_general));
      final stale = step(choice, press, recipients: [a]).state;
      expect(stale.privateCard, isNull);
      expect(stale.conv(_general).draft, '/units x');
      expect(_type(stale, '/units xy').commandChoice, isNull);
      final sent = step(choice, press).state;
      final q = sent.privateCard!.question;
      expect(q.recipient, b);
      expect(step(sent, press).state.privateCard!.question, same(q));
      for (final expired in [
        step(sent, CloseCommand(sent.privateCard!, sent.commandEpoch)).state,
        step(sent, const SelectChat('#dev')).state,
        step(sent, const WindowFocusChanged(true), recipients: [a]).state,
      ]) {
        expect(expired.privateCard, isNull);
        expect(
          step(
            expired,
            CardAnswered(q, (title: 'late', lines: ['late'])),
          ).state.privateCard,
          isNull,
        );
      }
    },
  );

  property('only a fresh focused submission releases bounded argument bytes', (
    tc,
  ) {
    final count = tc.draw(integers(min: 509, max: 515));
    final focused = tc.draw(booleans());
    final selected = tc.draw(booleans());
    final draft = '/units ${'é' * count}';
    var s = _type(openCommands([a]), draft);
    if (selected) s = step(s, const Reply(_general, 'q')).state;
    if (!focused) s = step(s, const WindowFocusChanged(false)).state;
    final result = submit(s);
    expect(
      result.state.privateCard != null,
      focused && !selected && count <= 512,
    );
    expect(result.state.conv(_general).composer, s.conv(_general).composer);
    expect(result.state.commandHistory, isEmpty);
    expect(result.effects.whereType<SendCommand>(), isEmpty);
  });

  property('replacement during a word and restart require a new choice', (tc) {
    final split = tc.draw(integers(min: 1, max: 6));
    const text = '/units "Sam Lee" /msg';
    final partial = _type(openCommands([a]), text.substring(0, split));
    final replaced = step(
      partial,
      const WindowFocusChanged(true),
      recipients: [b],
    ).state;
    final restored = step(
      openCommands([b]),
      const DraftChanged(_general, text, 1, 4, replaying: true),
    ).state;
    for (final typed in [_type(replaced, text), restored]) {
      final refused = submit(typed);
      expect(refused.effects.whereType<SendCommand>(), isEmpty);
      expect(refused.state.privateCard, isNull);
      expect(refused.state.conv(_general).box, typed.conv(_general).box);
      expect(refused.state.commandChoice, isNull);
      final chosen = step(
        typed,
        ChooseCommand((recipient: b, text: text, epoch: typed.commandEpoch)),
      ).state;
      final q = submit(chosen).state.privateCard!.question;
      expect(q.recipient, b);
      expect(q.argument, '"Sam Lee" /msg');
    }
  });

  property(
    'two command publishers never intercept a native send or its receipt',
    (tc) {
      final enabled = tc.draw(booleans());
      final words = [a, b, recipient(3, word: 'msg')];
      UiState start() => enabled ? openCommands(words) : _open(_pair);
      var s = start();
      for (final action in tc.draw(
        lists(
          sampled([
            'choose',
            'blur',
            'change',
            'restart',
            'switch',
            'copy',
            'dismiss',
          ]),
          minSize: 1,
          maxSize: 24,
        ),
      )) {
        final draft = '/units $action';
        s = _type(s, draft);
        final chosen = tc.draw(booleans()) ? a : b;
        final offered = ChooseCommand((
          recipient: chosen,
          text: draft,
          epoch: s.commandEpoch,
        ));
        s = step(s, offered).state;
        final attempt = submit(s);
        expect(attempt.effects.whereType<SendCommand>(), isEmpty);
        s = attempt.state;
        expect(s.conv(_general).draft, draft);
        expect(s.commandHistory, isEmpty);
        expect(s.pending, isEmpty);
        if (!enabled) {
          expect(s.privateCard, isNull);
          expect(_error(s), contains('Unknown command'));
          continue;
        }
        final question = s.privateCard!.question;
        expect(question.recipient, chosen);
        expect(question.argument, action);
        switch (action) {
          case 'blur':
            s = step(s, const WindowFocusChanged(false, hidden: true)).state;
            s = answer(s);
            final card = s.privateCard!;
            final press = CloseCommand(card, s.commandEpoch, use: true);
            s = step(s, const WindowFocusChanged(true)).state;
            s = step(s, press).state;
            expect(s.privateCard, same(card));
            expect(s.conv(_general).draft, draft);
          case 'change':
            s = answer(_type(s, 'newer'));
            expect(s.canUseCard(s.privateCard!), isFalse);
          case 'restart':
            s = start();
            expect(s.privateCard, isNull);
          case 'switch':
            s = step(s, const SelectChat('#dev')).state;
            s = step(s, const SelectChat(_general)).state;
            expect(s.privateCard, isNull);
          case 'copy':
            s = answer(s);
            s = step(
              s,
              CloseCommand(s.privateCard!, s.commandEpoch, use: true),
            ).state;
            expect(s.conv(_general).draft, '//msg Sam private\nline 2');
            expect(s.privateCard, isNull);
          case 'dismiss':
            s = step(s, CloseCommand(s.privateCard!, s.commandEpoch)).state;
            expect(s.privateCard, isNull);
        }
        expect(s.windowFocused, isTrue);
      }
      final direct = tc.draw(booleans());
      final text = direct ? '/msg "Sam Lee" hi' : '//roll 1d6';
      final sent = submit(_type(s, text));
      final target = direct ? _dm : _general;
      final body = direct ? 'hi' : '/roll 1d6';
      final post = _post(sent, target, body);
      expect(
        sent.state.commandHistory.map((c) => c.text),
        direct ? [text] : <String>[],
      );
      final refused = _refuse(sent);
      expect(refused.pending, isEmpty);
      expect(refused.conv(target).composer, post.copy);
      expect(refused.conv(target).draft, direct ? 'hi' : '//roll 1d6');
    },
  );

  const up = RecallCommand(_general, older: true);
  const down = RecallCommand(_general, older: false);

  property('a history cursor never moves a draft to another chat', (tc) {
    var state = _open(_pair);
    final drafts = {_general: '', _dm: ''};
    final history = <RecalledCommand>[];
    int? index;
    var chat = _general;
    for (final action in tc.draw(
      lists(
        sampled(['older', 'newer', 'edit', 'switch', 'command']),
        minSize: 1,
        maxSize: 60,
      ),
    )) {
      switch (action) {
        case 'older':
          if (history.isNotEmpty) {
            index = ((index ?? history.length) - 1).clamp(
              0,
              history.length - 1,
            );
          }
          state = step(state, RecallCommand(chat, older: true)).state;
        case 'newer':
          if (index != null) {
            index = index + 1 == history.length ? null : index + 1;
          }
          state = step(state, RecallCommand(chat, older: false)).state;
        case 'switch':
          index = null;
          chat = chat == _general ? _dm : _general;
          state = step(state, SelectChat(chat)).state;
        case 'edit':
          final text = '$chat ${tc.draw(integers(min: 0, max: 5))}';
          index = null;
          drafts[chat] = text;
          state = _type(state, text);
        case 'command':
          final n = tc.draw(integers(min: 0, max: 5));
          final entry = switch (n) {
            0 => (text: '/msg sam hello', target: _dm),
            1 => (text: '/join general', target: _general),
            2 => (text: '/me ${'🦊' * 8192}', target: null),
            _ => (text: '/me $n', target: null),
          };
          if (n != 2 && history.lastOrNull != entry) history.add(entry);
          index = null;
          drafts[chat] = '';
          state = _submit(state, entry.text).state;
          chat = entry.target ?? chat;
      }
      expect(state.activeChat, chat);
      expect(state.commandHistory, history);
      for (final id in drafts.keys) {
        expect(state.conv(id).draftToSave.draft.text, drafts[id]);
        expect(
          state.conv(id).draft,
          id == chat && index != null ? history[index].text : drafts[id],
        );
      }
    }
  });

  property(
    'global recall walks only submitted commands and returns to the selection',
    (tc) {
      var s = _open(_pair);
      final history = <String>[];
      for (final prefix in tc.draw(
        lists(
          sampled(const [
            'hello ',
            '//msg sam ',
            ' /help ',
            '/ME  ',
            '/msg "Sam Lee" ',
            '/unknown ',
          ]),
          maxSize: 24,
        ),
      )) {
        final chat = tc.draw(sampled(const [_general, _dm]));
        s = step(s, SelectChat(chat)).state;
        final text = '$prefix🚀 ${history.length}  ';
        s = _submit(s, text).state;
        if (prefix == '/ME  ' || prefix == '/msg "Sam Lee" ') history.add(text);
        if (s.dialog != null) s = step(s, const Escape()).state;
      }
      s = step(s, const SelectChat(_general)).state;
      s = step(s, const DraftChanged(_general, 'a draft', 6, 2)).state;
      final original = s.conv(_general).composer;
      for (final text in history.reversed) {
        s = step(s, up).state;
        expect(s.conv(_general).draft, text);
        expect(s.conv(_general).draftToSave, original);
      }
      s = step(s, up).state;
      for (final text in history) {
        expect(s.conv(_general).draft, text);
        s = step(s, down).state;
      }
      expect(s.conv(_general).composer, original);
    },
  );

  Snapshot start(List<Object?> history) =>
      Snapshot.fromJson({..._network.toJson(), 'command_history': history});

  property('only the newest 1000 distinct runs survive startup and append', (
    tc,
  ) {
    final count = tc.draw(integers(min: 990, max: 1010));
    final before = _open(
      start([
        for (var i = 0; i < count; i++) ...[
          ['/me $i', null],
          ['/me $i', null],
        ],
        ['plain', null],
        ['//help', null],
      ]),
    );
    final sent = _submit(before, '/me $count');
    final again = _submit(sent.state, '/me $count');
    expect(before.commandHistory.length, count.clamp(0, 1000));
    expect(again.state.commandHistory, [
      for (var i = (count - 999).clamp(0, count); i <= count; i++)
        (text: '/me $i', target: null),
    ]);
    expect(sent.effects.whereType<SendCommand>().map((e) => e.command.op), [
      'submit',
      'remember_command',
    ]);
    expect(again.effects.whereType<SendCommand>().single.command.op, 'submit');
    expect(again.state.commandHistory.clear, throwsUnsupportedError);
  });

  test('only the initial successful subscription supplies destinations', () {
    const history = [
      ['/help', null],
      ['/join general', '#old'],
    ];
    final view = start(history);
    expect(view.toJson()['command_history'], history);
    expect(
      () => start([
        ['/msg sam hi', 1],
      ]),
      throwsFormatException,
    );
    final restored = step(_open(view), up).state;
    expect(restored.conv(_general).draft, '/join general');
    final rejected = step(restored, const Submit(_general));
    expect(rejected.effects.whereType<SendCommand>(), isEmpty);
    expect(_error(rejected.state), contains('Check the destination'));
    final push = CoreSnapshot(
      Snapshot.fromJson({..._network.toJson(), 'rev': 2}),
    );
    final next = step(step(rejected.state, const Escape()).state, push).state;
    final edited = _type(next, '/join #general');
    final accepted = step(edited, const Submit(_general));
    final save = accepted.effects.whereType<SendCommand>().single.command;
    expect(save.op, 'remember_command');
    expect(save.args, {'text': '/join #general', 'target': _general});
    final help = _submit(accepted.state, '/help');
    expect(help.effects.whereType<SendCommand>().single.command.args, {
      'text': '/help',
      'target': null,
    });
    final late = step(
      _open(_network),
      CoreSnapshot(Snapshot.fromJson({...view.toJson(), 'rev': 2})),
    ).state;
    expect(late.commandHistory, isEmpty);
    expect(_submit(late, '/help').effects.whereType<SendCommand>(), isEmpty);
  });

  test('a push cannot claim or displace the startup history receipt', () {
    final subscribe = Inject(Command.discordChannels(const []));
    final request = step(UiState(clientId: 'c'), subscribe);
    CoreSnapshot answer(int rev, {int? seq, String? error}) => CoreSnapshot(
      Snapshot.fromJson({
        ..._network.toJson(),
        'rev': rev,
        'seq': ?seq,
        'error': ?error,
        'command_history': [
          ['/me saved $rev', null],
        ],
      }),
    );
    final first = request.effects.whereType<SendCommand>().single.seq;
    final pushed = step(request.state, answer(2)).state;
    final refused = step(pushed, answer(1, seq: first, error: 'refused')).state;
    expect(refused.commandHistory, isEmpty);
    final again = step(refused, subscribe);
    final seq = again.effects.whereType<SendCommand>().single.seq;
    final newer = step(again.state, answer(4, seq: first)).state;
    final local = _submit(
      step(newer, const SelectChat(_general)).state,
      '/me new',
    );
    final opened = step(local.state, answer(3, seq: seq));
    expect(opened.state.core.rev, 4);
    expect(opened.state.commandHistory.map((c) => c.text), [
      '/me saved 3',
      '/me new',
    ]);
    expect(
      opened.effects.whereType<SendCommand>().single.command.args['text'],
      '/me new',
    );
    final replay = step(opened.state, answer(5, seq: seq));
    expect(replay.state.commandHistory, opened.state.commandHistory);
    expect(replay.effects.whereType<SendCommand>(), isEmpty);
  });

  test(
    'paired and simulated views cannot load or persist private commands',
    () {
      for (final simulated in [true, false]) {
        final view = Snapshot.fromJson({
          ..._pair.toJson(),
          'simulated': simulated,
          'command_history': [
            ['/help', null],
          ],
        });
        final s = _open(view);
        expect(s.commandHistory, isEmpty);
        final sent = _submit(s, '/msg sam private');
        _post(sent, _dm, 'private');
        final moved = step(
          sent.state,
          CoreSnapshot(
            Snapshot.fromJson({
              ...view.toJson(),
              'rev': 2,
              'local_endpoint': 'other',
            }),
          ),
        ).state;
        expect(moved.commandHistory, isEmpty);
      }
    },
  );

  test('a save receipt cannot clear a send failure or displace a draft', () {
    final sent = _submit(_open(start([])), '/me waves');
    final save = sent.effects.whereType<SendCommand>().last;
    final browsing = step(_type(sent.state, 'working'), up).state;
    final refused = _refuse(Step(browsing, sent.effects));
    expect(refused.lastError, 'refused');
    final saved = step(
      refused,
      CoreSnapshot(
        Snapshot.fromJson({..._network.toJson(), 'rev': 3, 'seq': save.seq}),
      ),
    ).state;
    expect(saved.lastError, 'refused');
    expect(saved.conv(_general).draft, '/me waves');
    final returned = step(saved, down).state;
    expect(returned.conv(_general).draft, 'working');
    expect(returned.conv(_general).otherDrafts.single.text, '* waves');
  });

  test('a new profile cannot inherit recall or its persistence grant', () {
    final s = step(
      _open(
        start([
          ['/me private', null],
        ]),
      ),
      up,
    ).state;
    final moved = step(
      s,
      CoreSnapshot(
        Snapshot.fromJson({
          ..._network.toJson(),
          'rev': 2,
          'local_endpoint': 'e' * 64,
        }),
      ),
    ).state;
    expect(moved.coreStopped, isNotNull);
    expect(moved.commandHistory, isEmpty);
    expect(moved.conv(_general).draft, isEmpty);
    expect(step(moved, up).state.conv(_general).draft, isEmpty);
  });

  for (final command in [
    '/msg "Sam Lee" private',
    '/query Sam Lee',
    '/join Project Room',
  ]) {
    test('$command and the displaced draft keep the original destination', () {
      var s = _submit(_open(_pair), command).state;
      s = step(s, const SelectChat(_general)).state;
      s = _type(s, '/msg "Sam Lee" unsent');
      s = step(s, up).state;
      expect(s.conv(_general).draft, command);
      s = step(
        s,
        CoreSnapshot(
          const Snapshot(
            rev: 2,
            online: true,
            rows: [],
            chats: [
              generalChannel,
              Chat(id: '@someone', name: 'Sam Lee', kind: 'dm'),
              Chat(id: '#else', name: 'Project Room', kind: 'channel'),
            ],
          ),
        ),
      ).state;
      for (final source in [
        s,
        step(step(s, down).state, up).state,
        step(s, down).state,
      ]) {
        final draft = source.conv(_general).draft;
        final result = _submit(
          source,
          draft.startsWith('/msg') ? '$draft!' : draft,
        );
        expect(result.effects.whereType<SendCommand>(), isEmpty);
        expect(result.state.activeChat, _general);
        expect(_error(result.state), contains('Check the destination'));
      }
    });
  }

  property(
    'a rename can consume only its own unedited text in either chat',
    (tc) {
      final native = '#native-${'1' * 64}';
      final chats = [_general, native];
      final rows = [..._network.rows];
      var rev = 0;
      Snapshot view({int? seq, String? name, String? error}) =>
          Snapshot.fromJson({
            ..._network.toJson(),
            'rows': [for (final row in rows) row.toJson()],
            'rev': ++rev,
            'seq': ?seq,
            'error': ?error,
            'can_set_self_name': true,
            'native_channels': true,
            'self_name_set': ?name,
            'chats': [
              generalChannel.toJson(),
              Chat(
                id: native,
                name: '#x',
                kind: 'channel',
                encrypted: true,
              ).toJson(),
            ],
          });
      var s = _open(view());
      var chat = _general;
      final startWithTail = tc.draw(booleans());
      final queues = {
        for (final id in chats)
          id: [
            _Copy('/nick Sam', quote: id == _general ? _parent : null),
            _Copy('/nick Sam', tail: ['future', id]),
            _Copy('/nick Sam'),
          ],
      };
      for (final id in chats) {
        final copies = [
          for (final c in queues[id]!)
            (
              draft: (text: c.text, base: 0, extent: 0, quote: c.quote),
              legacyQuote: false,
              postId: null,
              tail: c.tail,
              rename: null,
            ),
        ];
        s.conv(id).composer = copies.first;
        s.conv(id).copies.addAll(copies.skip(1));
      }
      _Copy? owner;
      ({int seq, String name, String chat})? pending;
      int? creating;
      final receipts = <Snapshot>[];
      final issued = <int>{};
      SendCommand? apply(UiEvent event) {
        final result = step(s, event);
        s = result.state;
        final sends = result.effects.whereType<SendCommand>();
        if (sends.isEmpty) return null;
        expect(issued.add(sends.single.seq), isTrue);
        return sends.single;
      }

      void check() {
        expect(s.activeChat, chat);
        for (final id in chats) {
          final expected = queues[id]!;
          final conv = s.conv(id);
          final actual = [conv.composer, ...conv.copies];
          expect(actual, hasLength(expected.length));
          for (final (i, draft) in expected.indexed) {
            final copy = actual[i];
            expect(copy.draft.text, draft.text);
            expect(copy.draft.quote, draft.quote);
            expect(copy.tail, draft.tail);
            expect(copy.rename?.seq, draft == owner ? pending!.seq : null);
          }
        }
      }

      void settle(bool confirmed) {
        final request = pending!;
        final answer = view(
          seq: request.seq,
          name: confirmed ? request.name : null,
          error: confirmed ? null : 'refused',
        );
        receipts.add(answer);
        expect(apply(CoreSnapshot(answer)), isNull);
        if (owner case final draft? when confirmed) {
          draft.text = '';
          if (draft.quote == null && draft.tail.isEmpty) {
            for (final queue in queues.values) {
              if (queue.first != draft) queue.remove(draft);
            }
          }
        }
        owner = null;
        pending = null;
      }

      // Exercise a receipt behind another copy even in short histories.
      final prefix = [
        if (startWithTail) 3,
        0,
        if (tc.draw(booleans())) ...[3, 16, 10],
      ];
      for (var i = 0; i < 32; i++) {
        final queue = queues[chat]!;
        final current = queue.first;
        final choice = i < prefix.length
            ? prefix[i]
            : tc.draw(integers(min: 0, max: 16));
        switch (choice) {
          case 0 || 1 || 2:
            if (!current.text.startsWith('/nick ')) continue;
            final send = apply(Submit(chat));
            final previous = pending;
            if (previous == null) {
              final name = current.text.substring(6);
              expect(send!.command.toJson(), {
                'op': 'set_self_name',
                'name': name,
              });
              pending = (seq: send.seq, name: name, chat: chat);
              owner = current;
            } else {
              expect(send, isNull);
              expect(s.dialog, isNull);
              final conflict =
                  previous.chat != chat ||
                  current.text != '/nick ${previous.name}';
              expect(
                s.conv(chat).commandError,
                conflict ? contains('pending') : isNull,
              );
            }
          case 3 || 4:
            expect(apply(NextDraft(chat)), isNull);
            if (queue.length > 1) {
              queue.removeAt(0);
              if (current.text.isNotEmpty ||
                  current.quote != null ||
                  current.tail.isNotEmpty) {
                queue.add(current);
              }
            }
          case 5 || 6:
            chat = chat == _general ? native : _general;
            apply(SelectChat(chat));
          case 7 || 8:
            final text = tc.draw(
              sampled(['/nick Sam', '/nick Lee', 'later', '/join #x']),
            );
            if (current.text != text && owner == current) owner = null;
            current.text = text;
            apply(DraftChanged(chat, text, 0, 0));
          case 9:
            if (owner == current) owner = null;
            apply(DraftPreedit(chat));
          case 10 || 11:
            if (pending != null) settle(choice == 10);
          case 12:
            apply(const OpenNewChannel());
            apply(const ChannelNameChanged('studio'));
            final send = apply(const CreateChannel());
            if (creating == null) {
              expect(send!.command.op, 'create_channel');
              creating = send.seq;
            } else {
              expect(send, isNull);
            }
            apply(const Escape());
          case 13:
            if (creating != null) {
              final answer = view(seq: creating, error: 'creation refused');
              receipts.add(answer);
              apply(CoreSnapshot(answer));
              creating = null;
            }
          case 14:
            if (receipts.isNotEmpty) {
              apply(CoreSnapshot(tc.draw(sampled(receipts))));
            }
          case 15:
            if (i > 16) {
              apply(const CoreStopped('stopped'));
              owner = null;
              if (pending case final r?) {
                apply(CoreSnapshot(view(seq: r.seq, name: r.name)));
              }
              check();
              return;
            }
          case 16:
            // An accepted post consumes just its copy. A refusal must
            // restore that same reply and its opaque fields.
            if (owner == current) owner = null;
            current.text = 'plain $i';
            apply(DraftChanged(chat, current.text, 0, 0));
            final post = apply(Submit(chat))!;
            expect(post.command.op, 'submit');
            expect(post.command.args['chat'], chat);
            expect(post.command.args['text'], current.text);
            expect(post.command.args['reply'], current.quote);
            expect(s.conv(chat).draft, isEmpty);
            final accepted = tc.draw(booleans());
            if (accepted) {
              rows.add(
                Row(
                  chat: chat,
                  author: localMember,
                  id: s.pending[post.seq]!.id,
                  eventId: (i + 1).toRadixString(16).padLeft(64, '0'),
                  text: current.text,
                  replyEvent: current.quote,
                  status: 'queued',
                ),
              );
              queue[0] = _Copy('');
            }
            final receipt = view(
              seq: post.seq,
              error: accepted ? null : 'post refused',
            );
            receipts.add(receipt);
            apply(CoreSnapshot(receipt));
            expect(s.pending, isEmpty);
        }
        check();
      }
      if (pending != null) settle(true);
      check();
    },
    testCases: 120,
  );

  property(
    'rename follows only its draft across recovery and channel creation',
    (tc) {
      const command = '/nick Sam';
      Snapshot view(int rev, {int? seq, String? answer, String? error}) =>
          Snapshot.fromJson({
            ..._network.toJson(),
            'rev': rev,
            'seq': ?seq,
            'error': ?error,
            'native_channels': true,
            'can_set_self_name': true,
            'self_name_set': ?answer,
          });
      final post = _submit(_open(view(1)), 'recover me');
      final rename = _submit(post.state, command);
      final seq = rename.effects.whereType<SendCommand>().single.seq;
      var s = step(
        rename.state,
        CoreSnapshot(
          view(2, seq: post.state.pending.keys.single, error: 'post refused'),
        ),
      ).state;
      void apply(UiEvent e) => s = step(s, e).state;
      const next = NextDraft(_general);
      apply(next);
      expect(s.conv(_general).draft, 'recover me');
      final other = tc.draw(sampled(['recover me', command, '/join #x']));
      s = _type(s, other);
      final turns = tc.draw(integers(min: 0, max: 5));
      for (var i = 0; i < turns; i++) {
        apply(next);
      }
      final originalActive = turns.isOdd;
      final preedit = tc.draw(booleans());
      if (preedit) apply(const DraftPreedit(_general));
      apply(const OpenNewChannel());
      apply(const ChannelNameChanged('studio'));
      final creation = step(s, const CreateChannel());
      final createSeq = creation.effects.whereType<SendCommand>().single.seq;
      expect(createSeq, isNot(seq));
      s = creation.state;
      final closed = tc.draw(booleans());
      if (closed) apply(const Escape());
      final stop = tc.draw(booleans());
      final refused = tc.draw(booleans());
      if (stop) apply(const CoreStopped('stopped'));
      final receipts = [
        CoreSnapshot(view(3, seq: seq, answer: refused ? null : 'Sam')),
        CoreSnapshot(view(4, seq: createSeq, error: 'creation refused')),
      ];
      for (final e in tc.draw(booleans()) ? receipts : receipts.reversed) {
        apply(e);
      }
      final keep = stop || refused || originalActive && preedit;
      final c = s.conv(_general);
      expect(c.awaitingName, isFalse);
      expect(c.draft, originalActive ? (keep ? command : '') : other);
      expect(c.otherDrafts.map((d) => d.text), [
        if (originalActive) other else if (keep) command,
      ]);
      if (!closed) {
        expect(s.dialog, isA<NewChannelDialog>());
        expect(s.creation.name, 'studio');
        expect(s.creation.sent, isNull);
        expect(s.creation.error, stop ? 'stopped' : 'creation refused');
        if (stop) expect(s.creation.id, isNull);
      }
    },
  );

  test('nick clears only the original draft on an exact local receipt', () {
    const name = 'Jose\u0301 Lee';
    const draft = '/nick "$name"';
    Snapshot view(int rev, {int? seq, String? answer, String? error}) =>
        Snapshot.fromJson({
          ..._network.toJson(),
          'rev': rev,
          'seq': ?seq,
          'error': ?error,
          'can_set_self_name': true,
          'self_name_set': ?answer,
        });
    final s = step(_open(view(1)), Reply(_general, _parent)).state;
    expect(_error(_local(s, '/nick A  B')), contains('single spaces'));
    expect(_error(_local(_open(_network), draft)), contains('account root'));
    final sent = _submit(s, draft);
    final send = sent.effects.whereType<SendCommand>().single;
    expect(send.command.toJson(), {'op': 'set_self_name', 'name': name});
    expect(sent.state.pending, isEmpty);
    expect(sent.state.conv(_general).draft, draft);
    expect(
      _submit(sent.state, draft).effects.whereType<SendCommand>(),
      isEmpty,
    );
    expect(_error(_local(sent.state, '/nick Alex')), contains('pending'));
    final unrelated = view(2, seq: send.seq + 1, answer: name);
    expect(
      step(sent.state, CoreSnapshot(unrelated)).state.conv(_general).draft,
      draft,
    );
    final pushed = step(sent.state, CoreSnapshot(view(3))).state;
    expect(pushed.conv(_general).draft, draft);
    final receipt = view(2, seq: send.seq, answer: name);
    expect(receipt.unprompted.selfNameSet, isNull);
    expect(receipt.unprompted.canSetSelfName, isTrue);
    final saved = step(pushed, CoreSnapshot(receipt)).state;
    expect(saved.conv(_general).draft, isEmpty);
    expect(saved.conv(_general).quote, _parent);
    expect(saved.core.rev, 3);
    for (final edited in [
      _type(pushed, 'new'),
      _type(_type(pushed, ''), draft),
    ]) {
      final result = step(edited, CoreSnapshot(receipt)).state;
      expect(result.conv(_general).draft, edited.conv(_general).draft);
    }
    for (final rejected in [
      view(2, seq: send.seq, error: 'paused'),
      view(2, seq: send.seq),
      view(2, seq: send.seq, answer: 'Sam'),
    ]) {
      final failed = step(pushed, CoreSnapshot(rejected)).state;
      expect(failed.lastError, isNotEmpty);
      expect(failed.conv(_general).draft, draft);
      expect(failed.conv(_general).quote, _parent);
      final retry = _submit(failed, draft);
      final again = retry.effects.whereType<SendCommand>().single;
      final confirmed = CoreSnapshot(view(4, seq: again.seq, answer: name));
      final done = step(retry.state, confirmed).state;
      expect(done.lastError, isNull);
      expect(done.conv(_general).draft, isEmpty);
      final problem = CoreSnapshot(view(5, error: 'unrelated problem'));
      final interrupted = step(retry.state, problem).state;
      expect(step(interrupted, confirmed).state.lastError, 'unrelated problem');
    }
    final moved = Snapshot.fromJson({
      ...receipt.toJson(),
      'rev': 4,
      'network_id': 'f' * 64,
    });
    final lost = step(pushed, CoreSnapshot(moved)).state;
    expect(lost.coreStopped, isNotNull);
    expect(lost.conv(_general).draft, draft);
    final stopped = step(pushed, const CoreStopped('Stopped')).state;
    expect(stopped.conv(_general).draft, draft);
    expect(stopped.conv(_general).awaitingName, isFalse);
    expect(_submit(stopped, draft).effects.whereType<SendCommand>(), isEmpty);
    final reopened = _submit(_open(view(1)), stopped.conv(_general).draft);
    expect(reopened.effects.whereType<SendCommand>().single.command.toJson(), {
      'op': 'set_self_name',
      'name': name,
    });
  });

  test('help lists /poll only where the core knows polls', () {
    for (final polls in [false, true]) {
      final s = _open(
        Snapshot.fromJson({..._network.toJson(), 'polls': polls}),
      );
      expect(s.core.polls, polls);
      final all = _help(_submit(s, '/help').state);
      expect(all, polls ? contains('/poll') : isNot(contains('/poll')));
      expect(all, contains('/reply TEXT'));
      expect(
        _help(_submit(s, '/help poll').state),
        contains(polls ? 'Ask a question' : 'Not in this version yet.'),
      );
    }
  });

  test('help is local; failures retain the entire draft for correction', () {
    final s = _open(_pair);
    final help = _local(s, '/help');
    expect(_help(help), contains('/reply TEXT'));
    expect(_help(help), contains('//'));
    expect(help.conv(_general).draft, isEmpty);
    final topic = _help(_local(s, '/help /msg'));
    expect(topic, contains('/msg TARGET TEXT'));
    expect(topic, isNot(contains('/join')));
    for (final text in [
      '/unknown private',
      '/help missing',
      '/me',
      '/nick Sam',
      '/reply no selection',
      '/msg Sam',
      '/msg #general private',
      '/msg mir private',
      '/query #dev',
      '/join @sam',
      '/join missing',
      '/msg sam private\nmore',
    ]) {
      final failed = _local(s, text);
      expect(_error(failed), isNotEmpty);
      expect(failed.activeChat, _general);
      expect(failed.conv(_general).draft, text);
    }
  });

  test('join and query open only whole, unambiguous names or IDs', () {
    final s = _open(_pair);
    for (final (text, id) in [
      ('/join project room', '#dev'),
      ('/join #dev', '#dev'),
      ('/query Sam Lee', _dm),
      ('/query @sam', _dm),
    ]) {
      final next = _local(s, text);
      expect(next.activeChat, id);
      expect(next.conv(_general).hasDraft, isFalse);
    }
    final ambiguous = _open(
      const Snapshot(
        rev: 1,
        online: true,
        chats: [
          ..._chats,
          Chat(id: '@other', name: 'SAM', kind: 'dm'),
          Chat(id: '@third', name: 'Sam Lee', kind: 'dm'),
          Chat(id: '#other', name: 'Dev', kind: 'channel'),
        ],
        rows: [],
      ),
    );
    for (final text in ['/msg @sam secret', '/query Sam Lee', '/join dev']) {
      final failed = _local(ambiguous, text);
      expect(failed.activeChat, _general);
      expect(_error(failed), contains('ambiguous'));
    }
  });

  test('a refused /msg belongs only to its DM, beside its own reply', () {
    final start = _open(_pair, _dm);
    final selected = step(start, const Reply(_dm, 'q')).state;
    final typed = step(selected, const DraftChanged(_dm, 'answer', 2, 4)).state;
    final original = typed.conv(_dm).composer;
    final s = step(typed, const SelectChat(_general)).state;
    const body = '/msg mira secret  ';
    final sent = _submit(s, '/msg "Sam Lee" $body');
    _post(sent, _dm, body);
    expect(sent.state.activeChat, _dm);
    expect(sent.state.conv(_dm).composer, original);
    final refused = _refuse(sent);
    expect(refused.activeChat, _dm);
    expect(refused.conv(_general).hasDraft, isFalse);
    expect(refused.conv(_general).otherDrafts, isEmpty);
    expect(refused.conv(_dm).composer, original);
    expect(refused.conv(_dm).otherDrafts.single.text, '/$body');
    final opened = step(refused, const SelectChat(_dm)).state;
    final recovered = step(opened, const NextDraft(_dm)).state;
    _post(step(recovered, const Submit(_dm, nowMs: 123)), _dm, body);
  });

  test('a directory update cannot redirect a typed name to a new ID', () {
    const replacement = Snapshot(
      rev: 2,
      online: true,
      chats: [
        generalChannel,
        Chat(id: '#dev', name: 'Old room', kind: 'channel'),
        Chat(id: '#new', name: 'Project Room', kind: 'channel'),
        Chat(id: _dm, name: 'Sam', kind: 'dm'),
        Chat(id: '@other', name: 'Sam Lee', kind: 'dm'),
      ],
      rows: [],
    );
    for (final (start, end) in [
      ('/join Project Room', ''),
      ('/query Sam Lee', ''),
      ('/msg "Sam Lee"', ' private'),
      ('/msg "Sam Lee" ', 'private'),
      ('/msg "Sam Lee" part', ' two'),
      ('/msg "Sam Lee" line\n', 'two'),
    ]) {
      final draft = _type(_open(_pair), start);
      final updated = step(draft, CoreSnapshot(replacement)).state;
      final text = '$start$end'.replaceAll('\n', ' ');
      final failed = _local(updated, text);
      expect(_error(failed), contains('destination'));
      expect(failed.activeChat, _general);
      expect(failed.conv(_general).draft, text);
      _post(_submit(failed, '/msg @sam private'), _dm, 'private');
    }
  });

  test('paired picker requires a choice for colliding IDs or shortcuts', () {
    final initial = _open(
      const Snapshot(
        rev: 1,
        online: true,
        chats: [
          generalChannel,
          Chat(id: '#other', name: '@mira', kind: 'channel'),
          Chat(id: '#numeric', name: '#1', kind: 'channel'),
          Chat(id: '@mira', name: 'Mira', kind: 'dm'),
        ],
        rows: [],
      ),
    );
    final picker = step(initial, const OpenPicker()).state;
    for (final query in ['@mira', '1']) {
      final typed = step(picker, PickerQuery(query)).state;
      expect(typed.pickerMatches, hasLength(2));
      final entered = step(typed, const PickerChoose()).state;
      expect(entered.dialog, isA<PickerDialog>());
      expect(entered.activeChat, _general);
      final target = typed.pickerMatches.last.id;
      final picked = step(entered, PickerChoose(chat: target)).state;
      expect(picked.dialog, isNull);
      expect(picked.activeChat, target);
    }
  });

  test('replacing a recovered literal with /msg cannot broadcast it', () {
    final recovered = _refuse(_submit(_open(_network), '//help'));
    for (final (base, extent) in [(0, 5), (5, 0)]) {
      final selected = step(
        recovered,
        DraftChanged(_general, '/help', base, extent),
      ).state;
      const command = '/msg mira private';
      final refused = _local(selected, command);
      expect(_error(refused), contains('No listed direct chat'));
      expect(refused.conv(_general).draft, command);
      _post(_submit(selected, '/$command'), _general, command);
    }
  });

  test('a selected reply cannot be redirected or reinterpreted', () {
    final s = _open(_pair);
    final selected = step(s, const Reply(_general, 'q')).state;
    final blocked = _local(selected, '/msg sam private');
    expect(_error(blocked), contains('reply'));
    expect(blocked.conv(_general).quote, 'q');
    const body = '/join dev';
    final sent = _submit(selected, '/reply $body');
    _post(sent, _general, body, reply: 'q');
    final again = step(_refuse(sent), const Submit(_general, nowMs: 123));
    _post(again, _general, body, reply: 'q');
  });

  test('plain actions and whitespace survive submission', () {
    final s = _open(_pair);
    _post(_submit(s, '/me waves'), _general, '* waves');
    _post(_submit(s, '  hello  '), _general, '  hello  ');
  });

  property('a paired refusal restores exactly one escape for retry', (tc) {
    final chat = tc.draw(sampled(const [_general, _dm]));
    final prefix = tc.draw(sampled(const ['/', '//', '/help', '/msg sam ']));
    final body = '$prefix${tc.draw(text(maxSize: 80))}';
    final sent = _submit(_open(_pair, chat), '/$body');
    _post(sent, chat, body);
    final refused = _refuse(sent);
    expect(refused.conv(chat).draft, '/$body');
    expect(refused.conv(chat).otherDrafts, isEmpty);
    _post(step(refused, Submit(chat, nowMs: 123)), chat, body);
  });

  test('a writable source cannot bypass a restricted DM', () {
    final s = _open(_textOnly, safeChannel.id);
    expect(s.canSendText(safeChannel.id), isTrue);
    expect(_error(_local(s, '/msg sam private')), contains('read-only'));
  });

  property('paused chats accept commands but cannot release text', (tc) {
    final chat = tc.draw(sampled(const [_discord, _general, '@mira']));
    final s = _paused(chat);
    expect(s.canSendText(chat), isFalse);
    expect(s.canSendText(_dm), chat == _discord);
    final quote = chat == _general ? _parent : null;
    expect(s.conv(chat).quote, quote);

    final help = _local(s, '/help');
    expect(_help(help), contains('/join'));
    expect(help.conv(chat).draft, isEmpty);
    expect(help.conv(chat).quote, quote);
    final dm = tc.draw(sampled(const ['@sam', '"Sam Lee"', 'SAM']));
    for (final (command, target) in [
      ('/join #dev', '#dev'),
      ('/query $dm', _dm),
    ]) {
      final next = _local(s, command);
      expect(next.activeChat, target);
      expect(next.dialog, isNull);
      expect(next.conv(chat).draft, isEmpty);
      expect(next.conv(chat).quote, quote);
    }

    final parts = lists(
      sampled(const [' ', '\t', '/', '/help', '"', '🚀', 'e\u0301']),
      maxSize: 12,
    );
    final body = '${tc.draw(parts).join()}!${tc.draw(parts).join()}';
    for (final (draft, feedback) in [
      ('/unknown $body', contains('Unknown')),
      ('/msg "Sam Lee', contains('Usage')),
      ('/query missing', contains('direct chat')),
      ('/nick Sam', isNotEmpty),
      ('/msg $dm $body', isNotEmpty),
      ('/me $body', isNotEmpty),
      ('/reply $body', isNotEmpty),
    ]) {
      final failed = _local(s, draft);
      expect(_error(failed), feedback, reason: draft);
      expect(failed.activeChat, chat);
      expect(failed.conv(chat).draft, draft);
      expect(failed.conv(chat).quote, quote);
      expect(failed.conv(_dm).hasDraft, isFalse);
    }
    for (final draft in ['hello $body', ' /help', '//', '//$body']) {
      final blocked = _local(s, draft, enabled: false);
      expect(blocked.dialog, isNull);
      expect(blocked.conv(chat).draft, draft);
      expect(blocked.conv(chat).quote, quote);
    }
  });

  test('network retry compares the literal body, never the command', () {
    final s = _open(_network);
    const body = '/help';
    final sent = _submit(s, '/$body');
    final corrected = step(
      _refuse(sent),
      const DraftChanged(_general, '/help me', 8, 8),
    ).state;
    _post(
      step(corrected, const Submit(_general, nowMs: 123)),
      _general,
      '/help me',
    );
    final post = _post(sent, _general, body);
    expect(post.draft, body);
    for (final confirmed in [false, true]) {
      final restored = _refuse(
        sent,
        rows: [
          Row(
            chat: _general,
            id: post.id,
            author: localMember,
            eventId: confirmed ? 'e' * 64 : null,
            text: body,
            status: 'queued',
          ),
        ],
      );
      final retry = step(restored, const Submit(_general, nowMs: 123));
      expect(retry.state.commandHistory, isEmpty);
      expect(retry.state.dialog, isNull);
      expect(retry.state.conv(_general).hasDraft, isFalse);
      if (confirmed) {
        expect(retry.effects, isEmpty);
        expect(retry.state.pending, isEmpty);
      } else {
        expect(_post(retry, _general, body).id, post.id);
      }
    }
    final withheld = step(
      sent.state,
      SubmitWithheld(sent.state.pending.keys.single),
    ).state;
    expect(withheld.conv(_general).composer.postId, isNull);
    _post(step(withheld, const Submit(_general, nowMs: 123)), _general, body);
  });

  test(
    'changing a recovered quote preserves literal text and draft extensions',
    () {
      final s = _open(_network);
      const tail = ['future field'];
      s.conv(_general).composer = (
        draft: Conv.empty.draft,
        legacyQuote: false,
        rename: null,
        postId: null,
        tail: tail,
      );
      final selected = step(s, Reply(_general, _parent)).state;
      final sent = _submit(selected, '/reply /help');
      final original = _post(sent, _general, '/help', reply: _parent);
      final changed = step(_refuse(sent), const CancelQuote(_general)).state;
      final next = _post(
        step(changed, const Submit(_general, nowMs: 123)),
        _general,
        '/help',
      );
      expect(next.id, isNot(original.id));
      expect(next.copy.tail, tail);
    },
  );
}
