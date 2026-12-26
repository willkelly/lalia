import 'package:flutter/foundation.dart' show TargetPlatform;
import 'package:flutter/services.dart' show LogicalKeyboardKey;
import 'package:flutter/widgets.dart' show Size;
import 'package:flutter_test/flutter_test.dart';
import 'package:hegeltest_flutter/hegeltest_flutter.dart'
    show booleans, integers, sampled;
import 'package:lalia/core/protocol.dart';
import 'package:lalia/ui/ident.dart';
import 'package:lalia/ui/model.dart';
import 'package:lalia/ui/store.dart';

import 'support/app.dart';
import 'support/hegel.dart';
import 'support/player.dart';

final _chat = generalChannel.id;
final _msg = 'e' * 96;

Snapshot _shown(
  Poll poll, {
  required int rev,
  int? seq,
  String? error,
  String? alreadySent,
  bool newer = false,
  String question = 'Lunch?',
  bool polls = true,
}) => Snapshot(
  rev: rev,
  seq: seq,
  error: error,
  online: false,
  chats: const [generalChannel],
  rows: [
    Row(
      chat: _chat,
      id: 'm',
      eventId: _msg,
      author: localMember,
      text: question,
      status: 'sent',
      poll: poll,
      newer: newer,
    ),
  ],
  defaultChat: _chat,
  localEndpoint: '1' * 64,
  networkId: '2' * 64,
  extensions: {
    'changes_posts': true,
    'polls': polls,
    'already_sent': ?alreadySent,
  },
);

void main() {
  property('one vote is sent at a time, the last press is the last vote, and '
      'a vote that was not saved leaves no mark', (tc) {
    final core = Staged();
    final store = Store(core, clientId: 'a');
    final most = tc.draw(sampled([1, 3]));
    var rev = 0;
    var saved = <int>{};
    void show({int? seq, String? error}) => core.out.add(
      _shown(
        Poll(
          choices: const ['a', 'b', 'c'],
          most: most,
          votes: {if (saved.isNotEmpty) localMember: saved.toList()},
        ),
        rev: ++rev,
        seq: seq,
        error: error,
      ),
    );
    show();
    store
      ..dispatch(const ViewportChanged(fit: 1, lines: 40))
      ..dispatch(SelectChat(_chat));
    core.sent.clear();
    Set<int> mine() => store.state.myChoices(store.state.rowsOf(_chat).single);

    var wish = <int>{};
    final actions = <Object?>{};
    void answer(String? error) {
      final (command, seq) = core.sent.removeLast();
      expect(command.op, 'vote');
      expect(actions.add(command.args['opid']), isTrue);
      if (error == null) {
        saved = {...command.args['choices']! as List<int>};
      } else {
        wish = saved;
      }
      show(seq: seq, error: error);
    }

    for (var n = tc.draw(integers(min: 1, max: 20)); n > 0; n--) {
      if (core.sent.isNotEmpty && tc.draw(booleans())) {
        answer(tc.draw(booleans()) ? 'This poll is closed.' : null);
      } else {
        final n = tc.draw(integers(min: 0, max: 2));
        wish = wish.contains(n)
            ? wish.difference({n})
            : {if (most > 1) ...wish, n};
        store.dispatch(PressChoice(_chat, _msg, n));
      }
      expect(mine(), wish);
      expect(core.sent.length, lessThan(2));
    }
    while (core.sent.isNotEmpty) {
      answer(null);
    }
    expect(mine(), wish);
    expect(saved, wish);
    store.dispose();
  });

  testWidgets('a closed poll and one of a later version take no vote, and the '
      'second has no numbers', (tester) async {
    final core = Staged();
    await pumpApp(tester, core: core);
    for (final (rev, newer) in [false, true].indexed) {
      core.out.add(
        _shown(
          Poll(
            choices: const ['Pizza', 'Sushi'],
            votes: {
              '3' * 64: const [0],
            },
            closed: !newer,
            newer: newer,
          ),
          rev: rev + 1,
          newer: newer,
        ),
      );
      await tester.pumpAndSettle();
      expect(find.text('Pizza'), findsOneWidget);
      expect(
        find.text('Part of this message needs a newer Lalia.'),
        newer ? findsOneWidget : findsNothing,
      );
      expect(find.text('Closed'), newer ? findsNothing : findsOneWidget);
      expect(find.text('1'), newer ? findsNothing : findsOneWidget);
      core.sent.clear();
      await tester.tap(find.text('Pizza'), warnIfMissed: false);
      await tester.pumpAndSettle();
      expect(core.sent.where((c) => c.$1.op == 'vote'), isEmpty);
    }
  });

  testWidgets('a poll with a vote of a later version shows the others and says '
      'that something is missing', (tester) async {
    final core = Staged();
    await pumpApp(tester, core: core);
    core.out.add(
      _shown(
        Poll(
          choices: const ['Pizza', 'Sushi'],
          votes: {
            '3' * 64: const [0],
          },
        ),
        rev: 1,
        newer: true,
      ),
    );
    await tester.pumpAndSettle();
    expect(find.text('1 person voted'), findsOneWidget);
    expect(
      find.text('Part of this message needs a newer Lalia.'),
      findsOneWidget,
    );
    core.sent.clear();
    await tester.tap(find.text('Pizza'));
    await tester.pumpAndSettle();
    expect(core.sent.where((c) => c.$1.op == 'vote'), hasLength(1));
  });

  testWidgets('a vote that comes after the close shows beside what the creator '
      'saw', (tester) async {
    final core = Staged();
    await pumpApp(tester, core: core);
    for (final (n, seen) in [
      [1, 0],
      [0, 0],
    ].indexed) {
      core.out.add(
        _shown(
          Poll(
            choices: const ['Pizza', 'Sushi'],
            votes: {
              '3' * 64: const [0],
            },
            closed: true,
            seen: seen,
          ),
          rev: n + 1,
        ),
      );
      await tester.pumpAndSettle();
      final late = seen[0] == 0;
      expect(
        find.text('Closed. Votes that arrived later are counted.'),
        late ? findsOneWidget : findsNothing,
      );
      expect(find.text('Closed'), late ? findsNothing : findsOneWidget);
      expect(
        find.textContaining('0 at closing', findRichText: true),
        late ? findsWidgets : findsNothing,
      );
    }
  });

  testWidgets('a poll with two equal choices or a long one cannot be created', (
    tester,
  ) async {
    final core = Staged();
    final store = await pumpApp(tester, core: core);
    core.out.add(_shown(const Poll(choices: ['a', 'b']), rev: 1));
    await tester.pumpAndSettle();
    store
      ..dispatch(OpenPoll(_chat))
      ..dispatch(const QuestionChanged('Lunch?'))
      ..dispatch(const ChoiceChanged(0, 'Pizza'));
    core.sent.clear();
    for (final (second, created) in [
      ('', 0),
      (' Pizza ', 0),
      ('x' * 101, 0),
      ('x' * 100, 1),
    ]) {
      store.dispatch(ChoiceChanged(1, second));
      await tester.pumpAndSettle();
      expect(
        find.text('This choice is already in the list.'),
        second.contains('Pizza') ? findsOneWidget : findsNothing,
      );
      expect(
        find.text('101 of 100 characters'),
        second.length > 100 ? findsOneWidget : findsNothing,
      );
      await tester.tap(find.text('Create poll'), warnIfMissed: false);
      await tester.pump();
      expect(core.sent.where((c) => c.$1.op == 'new_poll').length, created);
    }
  });

  testWidgets('where the text leaves no room for the button, /poll asks', (
    tester,
  ) async {
    tester.platformDispatcher.textScaleFactorTestValue = 2;
    addTearDown(tester.platformDispatcher.clearTextScaleFactorTestValue);
    final core = Staged();
    final store = await pumpApp(tester, core: core, size: const Size(320, 700));
    core.out.add(_shown(const Poll(choices: ['a', 'b']), rev: 1));
    await tester.pumpAndSettle();
    expect(byId(ident('poll', _chat)), findsNothing);
    await tester.enterText(composer(_chat), '/poll Lunch?');
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await tester.pumpAndSettle();
    expect(
      store.state.dialog,
      isA<PollDialog>().having((d) => d.question, 'question', 'Lunch?'),
    );
    expect(find.text('Lunch?'), findsNWidgets(2));
    expect(store.state.conv(_chat).draft, isEmpty);
    expect(core.sent.where((c) => c.$1.op == 'submit'), isEmpty);
  });

  property('a click on a notification takes no poll away, also while its '
      'answer is still to come', (tc) {
    final core = Staged();
    final store = Store(core, clientId: 'a');
    core.out.add(_shown(const Poll(choices: ['a', 'b']), rev: 1));
    UiState s() => store.state;
    final empty = tc.draw(booleans());
    store
      ..dispatch(SelectChat(_chat))
      ..dispatch(OpenPoll(_chat));
    expect(s().dialog, isA<PollDialog>());
    if (!empty) {
      store
        ..dispatch(const QuestionChanged('Lunch?'))
        ..dispatch(const ChoiceChanged(0, 'yes'))
        ..dispatch(const ChoiceChanged(1, 'no'));
    }
    final sent = !empty && tc.draw(booleans());
    if (sent) store.dispatch(const SavePoll());
    store.dispatch(OpenMessage(_chat, null));
    expect(s().dialog, isNull, reason: 'the message is shown');
    if (sent) {
      final seq = core.sent.last.$2;
      final how = tc.draw(
        sampled(['created', 'already', 'refused', 'stopped', 'later']),
      );
      switch (how) {
        case 'created' || 'already' || 'refused':
          final error = switch (how) {
            'refused' => 'the disk failed',
            'already' => 'Other content.',
            _ => null,
          };
          core.out.add(
            _shown(
              const Poll(choices: ['a', 'b']),
              rev: 2,
              seq: seq,
              error: error,
              alreadySent: how == 'already' ? _msg : null,
            ),
          );
          expect(s().lastError, switch (how) {
            'refused' => contains('The poll in General was not created'),
            'already' => allOf(
              contains('the poll in General was already created'),
              isNot(contains('not created')),
            ),
            _ => isNull,
          });
        case 'stopped':
          store.dispatch(const CoreStopped('gone'));
          expect(s().aside.values.single, isA<PollDialog>());
          return;
      }
      store.dispatch(OpenPoll(_chat));
      final d = s().dialog! as PollDialog;
      expect(d.question, how == 'created' ? '' : 'Lunch?');
      expect(d.sent, how == 'later' ? seq : null);
      expect(d.error, switch (how) {
        'refused' => 'the disk failed',
        'already' => contains('already created'),
        _ => null,
      });
      return;
    }
    // Words after /poll do not take the place of the poll that waits.
    store
      ..dispatch(DraftChanged(_chat, '/poll Tea?', 10, 10))
      ..dispatch(Submit(_chat));
    if (empty) {
      expect((s().dialog! as PollDialog).question, 'Tea?');
      return;
    }
    expect(s().dialog, isNull);
    expect(s().conv(_chat).draft, '/poll Tea?');
    expect(s().conv(_chat).commandError, contains('Another poll waits here'));
    store.dispatch(OpenPoll(_chat));
    final d = s().dialog! as PollDialog;
    expect(d.question, 'Lunch?');
    expect(d.choices, ['yes', 'no', '']);
    store
      ..dispatch(const DiscardPoll())
      ..dispatch(OpenPoll(_chat));
    expect((s().dialog! as PollDialog).question, '');
  });

  test('/poll in a chat without polls says so and keeps the words', () {
    final core = Staged();
    final store = Store(core, clientId: 'a');
    core.out.add(_shown(const Poll(choices: ['a', 'b']), rev: 1, polls: false));
    store
      ..dispatch(SelectChat(_chat))
      ..dispatch(DraftChanged(_chat, '/poll Lunch?', 12, 12))
      ..dispatch(Submit(_chat));
    expect(store.state.dialog, isNull);
    expect(store.state.conv(_chat).draft, '/poll Lunch?');
    expect(
      store.state.conv(_chat).commandError,
      'You cannot create a poll in this chat.',
    );
    store.dispose();
  });

  testWidgets('a poll without a question is not called empty', (tester) async {
    final core = Staged();
    await pumpApp(tester, core: core);
    core.out.add(
      _shown(const Poll(choices: ['Pizza', 'Sushi']), rev: 1, question: ' '),
    );
    await tester.pumpAndSettle();
    expect(find.text('Pizza'), findsOneWidget);
    expect(find.text('Empty message.'), findsNothing);
  });

  testWidgets('a press over the limit sends nothing and says why', (
    tester,
  ) async {
    final core = Staged();
    await pumpApp(tester, core: core);
    core.out.add(
      _shown(
        Poll(
          choices: const ['Pizza', 'Sushi', 'Soup'],
          most: 2,
          votes: {
            localMember: const [0, 1],
          },
        ),
        rev: 1,
      ),
    );
    await tester.pumpAndSettle();
    core.sent.clear();
    final reason = find.text(
      'Refused: You can choose at most 2 answers in this poll.',
    );
    expect(reason, findsNothing);
    await tester.tap(find.text('Soup'));
    await tester.pumpAndSettle();
    expect(reason, findsOneWidget);
    expect(core.sent.where((c) => c.$1.op == 'vote'), isEmpty);
    // Giving one back makes room again.
    await tester.tap(find.text('Pizza'));
    await tester.pumpAndSettle();
    final vote = core.sent.where((c) => c.$1.op == 'vote').single.$1;
    expect(vote.args['choices'], [1]);
  });

  testWidgets(
    'a narrow window has the poll button beside the emoji button',
    (tester) async {
      final core = Staged();
      await pumpApp(tester, core: core, size: const Size(320, 700));
      core.out.add(_shown(const Poll(choices: ['a', 'b']), rev: 1));
      await tester.pumpAndSettle();
      final poll = tester.getRect(byId(ident('poll', _chat)));
      final emoji = tester.getRect(byId(ident('emoji', _chat)));
      final field = tester.getRect(composer(_chat));
      expect(poll.right, lessThanOrEqualTo(emoji.left));
      expect(emoji.right, lessThan(field.left));
      expect(field.width, greaterThan(100));
    },
    variant: TargetPlatformVariant.only(TargetPlatform.linux),
  );
}
