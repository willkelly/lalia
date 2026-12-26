import 'package:flutter/material.dart' hide Row;
import 'package:flutter_test/flutter_test.dart';
import 'package:hegeltest/hegeltest.dart' show booleans, integers;
import 'package:lalia/core/protocol.dart' show Row;
import 'package:lalia/ui/ident.dart';
import 'package:lalia/ui/model.dart';

import 'app.dart';
import 'chat_gestures.dart';
import 'screen_devices.dart';
import 'screen_model.dart';
import 'screen_world.dart';

/// All that people do with polls, beside what they do with every message.
class PollGestures extends ScreenFeature {
  const PollGestures();

  @override
  Future<void> begin(World w, Device d) async {
    if (w.tc.draw(booleans())) await _askIn(w, d, faults: false);
  }

  /// A poll is a message: its line is the one of the question.
  @override
  List<String>? words(Device d, Row r) => null;

  @override
  List<String> below(Device d, Row r) {
    final poll = r.poll;
    if (poll == null) return const [];
    final tally = d.store.state.tally(r, poll);
    return [
      for (final (n, names) in tally.names.indexed) ...[
        poll.choices[n],
        if (names.isNotEmpty) names.join(', '),
        ?pollAtClose(tally, n),
        '${names.length}',
      ],
      pollSummary(poll, tally),
    ];
  }

  @override
  String? dialog(Device d) => switch (d) {
    Windowed(:final tester) =>
      byId('poll-question').evaluate().isEmpty
          ? null
          : tester.widget<TextField>(_box('poll-question')).controller!.text,
    Headless(:final store) => switch (store.state.dialog) {
      PollDialog(:final question) => question,
      _ => null,
    },
  };

  @override
  String? asked(Held held) => held.asking?.question;

  @override
  bool says(Headless d, String words) => switch (d.store.state.dialog) {
    PollDialog(:final error?) => error.contains(words),
    _ => false,
  };

  @override
  List<Gesture<Object?>> get gestures => [
    Gesture.keys(
      'ask',
      _askIn,
      saves: true,
      when: (w, d) =>
          !d.held.archived(d.chat) &&
          (!d.held.editing.containsKey(d.chat) || _hasButton(d)),
      leadsTo: const {
        'vote',
        'two answers',
        'close poll',
        'reopen poll',
        'late vote',
        'vote after closing',
      },
    ),
    _open,
    _command,
    _fill,
    _beside,
    _changeQuestion,
    _create,
    _discard,
    _vote,
    _twoAnswers,
    _close,
    _reopen,
    _lateVote,
    _voteAfter,
  ];
}

/// Polls that [d] shows, by whether they are closed there.
List<Deed> _polls(Device d, {required bool closed}) => [
  for (final l in textLines(d))
    if (d.held.ballot(l) case final poll? when (poll.closed != null) == closed)
      l,
];

/// Own polls that can be opened or closed. An open menu still offers what was
/// so when it was opened, also if the other device was quicker.
List<Deed> _offered(Device d, {required bool closed}) => [
  for (final l in ownLines(d))
    if (d.held.ballot(l) case final poll?
        when (d.held.menu?.closed ?? poll.closed != null) == closed)
      l,
];

Finder _box(String id) =>
    find.descendant(of: byId(id), matching: find.byType(TextField));

/// A narrow message box leaves the button out, sooner if other chats are open.
/// Beside a film a chat is 360 wide.
bool _hasButton(Device d) => switch (d) {
  Windowed(:final tester) =>
    tester.getRect(pane(d.chat)).width >= (d.held.panes.length > 1 ? 400 : 300),
  Headless() => true,
};

/// By its button, or by the command, which is the way where the button has no
/// room.
final _open = Gesture<void>(
  'open a poll by its button',
  window: (d, _) => d.tap(byId(ident('poll', d.chat))),
  headless: (d, _) => d.store.dispatch(OpenPoll(d.chat)),
);
final _command = Gesture<void>(
  'open a poll by /poll',
  window: (d, _) => _typeCommand(d),
  headless: (d, _) => _typeCommand(d),
);

/// It takes the place of what was typed there.
Future<void> _typeCommand(Device d) async {
  await d.type('/poll');
  await d.send();
  d.held.sent(d.chat);
}

final _fill = Gesture<Asked>(
  'fill in a poll',
  window: (d, poll) async {
    await d.tester.enterText(_box('poll-question'), poll.question);
    for (final (n, choice) in poll.choices.indexed) {
      await d.tester.enterText(_box('poll-choice-$n'), choice);
      await d.tester.pumpAndSettle();
    }
    if (poll.several) await d.tap(find.text('Several answers').last);
  },
  headless: (d, poll) {
    d.store
      ..dispatch(QuestionChanged(poll.question))
      ..dispatch(SeveralChanged(poll.several));
    for (final (n, choice) in poll.choices.indexed) {
      d.store.dispatch(ChoiceChanged(n, choice));
    }
  },
);

final _changeQuestion = Gesture<String>(
  'change the question',
  window: (d, text) => d.tester.enterText(_box('poll-question'), text),
  headless: (d, text) => d.store.dispatch(QuestionChanged(text)),
);

/// The button says something else while it waits for the answer.
final _create = Gesture<void>(
  'create the poll',
  window: (d, _) => d.tap(
    find.descendant(of: byId('dialog'), matching: find.byType(FilledButton)),
  ),
  headless: (d, _) => d.store.dispatch(const SavePoll()),
);

final _discard = Gesture<void>(
  'discard the poll',
  window: (d, _) async {
    // It is not there while the dialog waits for its answer.
    final button = find.text('Discard poll');
    if (button.evaluate().isNotEmpty) await d.tap(button);
  },
  headless: (d, _) => d.store.dispatch(const DiscardPoll()),
);

final _beside = Gesture<void>(
  'click beside the poll',
  window: (d, _) => d.leave(),
  headless: (d, _) => d.store.dispatch(const Escape()),
);

Future<void> _askIn(World w, Device d, {bool faults = true}) async {
  final Asked poll = (
    question: w.newText(),
    choices: [
      for (var n = w.tc.draw(integers(min: 2, max: 3)); n > 0; n--) 'choice $n',
    ],
    several: w.tc.draw(booleans()),
  );
  w.note('${d.name}: ask $poll in ${d.chat}');
  // While a message is edited the box holds its text.
  final editing = d.held.editing.containsKey(d.chat);
  final button = _hasButton(d);
  if (d is Windowed) {
    final there = byId(ident('poll', d.chat)).evaluate().isNotEmpty;
    expect(there, button, reason: 'the button for a poll');
  }
  final command = !button || !editing && w.tc.draw(booleans());
  w.note('  by ${command ? '/poll' : 'its button'}');
  await (command ? _command : _open).press(d, null);
  await _fill.press(d, poll);
  d.held.asking = poll;
  if (w.tc.draw(booleans())) {
    w.note('  and click beside the dialog');
    await _beside.press(d, null);
    expect(d.dialog(), poll.question, reason: 'what was typed is not dropped');
  }
  if (faults && w.tc.draw(integers(min: 0, max: 4)) == 0) {
    w.note('  and discard it');
    await _discard.press(d, null);
    d.held.asking = null;
    return w.quiet();
  }
  void asked(Asked poll) {
    d.held.asking = null;
    w.did(d, poll);
  }

  await w.save(
    d,
    () => _create.press(d, null),
    () => asked(poll),
    faults: faults,
    repeat: () => _create.press(d, null),
    meanwhile: {
      'discard': () async {
        await _discard.press(d, null);
        expect(d.asks, isTrue, reason: 'its answer is still to come');
      },
    },
    other: () async {
      final Asked second = (
        question: w.newText(),
        choices: poll.choices,
        several: poll.several,
      );
      w.note('${d.name}: ask "${second.question}" instead');
      await _changeQuestion.press(d, second.question);
      d.held.asking = second;
      await _create.press(d, null);
      await w.quiet();
      d.core.release();
      await w.quiet();
      expect(d.says('was already created'), isTrue);
      w.pass(const Duration(seconds: 1));
      await _create.press(d, null);
      asked(second);
      await w.quiet();
    },
  );
}

typedef _Press = (Deed line, int choice);

Future<void> _pressChoice(Windowed d, _Press on) =>
    d.tap(byId(ident('choice', d.chat, d.row(on.$1).id, '${on.$2}')));

/// The whole vote of [d] in [line] once a drawn choice is pressed.
(int, Set<int>) _drawVote(World w, Device d, Deed line, Set<int> mine) {
  final (:asked, votes: _, closed: _) = d.held.ballot(line)!;
  final n = w.tc.draw(integers(min: 0, max: asked.choices.length - 1));
  w.note('  ${d.name}: press choice ${n + 1} of "${d.row(line).text}"');
  return (
    n,
    mine.contains(n) ? mine.difference({n}) : {if (asked.several) ...mine, n},
  );
}

final _vote = Gesture<_Press>(
  'vote',
  saves: true,
  when: (w, d) => _polls(d, closed: false).isNotEmpty,
  window: _pressChoice,
  headless: (d, on) =>
      d.store.dispatch(PressChoice(d.chat, sentId(d, on.$1), on.$2)),
  deed: (w, d, press) async {
    final line = w.pick(_polls(d, closed: false));
    final (n, chosen) = _drawVote(w, d, line, d.held.vote(line));
    void marked() => expect(
      d.page(d.chat),
      d.readable(d.chat),
      reason: 'the mark moves at once',
    );
    // A second press after a lost answer is a second entry with the same vote,
    // because the first one is not on the screen yet.
    await w.save(
      d,
      () => press((line, n)),
      () => w.did(d, (choices: chosen), on: line),
      anew: () => press((line, n)),
      meanwhile: {
        'press': () async {
          marked();
          final (then, instead) = _drawVote(w, d, line, chosen);
          await press((line, then));
          w.did(d, (choices: instead), on: line);
          marked();
        },
      },
    );
  },
);

/// Polls with several answers in which [d] has given fewer than two.
List<Deed> _missingAnswers(Device d) => [
  for (final l in _polls(d, closed: false))
    if (d.held.ballot(l)!.asked.several && d.held.vote(l).length < 2) l,
];

/// One press after the other, until [Device] d has given two answers. The first
/// one has to stay. By itself this seldom comes about.
final _twoAnswers = Gesture<_Press>(
  'two answers',
  when: (w, d) => _missingAnswers(d).isNotEmpty,
  window: _pressChoice,
  headless: (d, on) => _vote.headless!(d, on),
  deed: (w, d, press) async {
    final line = w.pick(_missingAnswers(d));
    w.note('${d.name}: give two answers to "${d.row(line).text}"');
    for (var n = 0; d.held.vote(line).length < 2; n++) {
      final mine = d.held.vote(line);
      if (mine.contains(n)) continue;
      await press((line, n));
      w.did(d, (choices: {...mine, n}), on: line);
      await w.quiet();
      w.pass(const Duration(seconds: 1));
    }
  },
);

/// The creator closes a poll before the deed that needs a closed one.
Future<void> _closeFirst(World w, Device d, Deed line) async {
  w.note('${d.name}: close "${d.row(line).text}" and then');
  final seen = d.held.counts(line);
  await _close.press(d, line);
  w.did(d, (closed: true, seen: seen), on: line);
  await w.quiet();
  w.pass(const Duration(seconds: 1));
}

/// Own polls that can be closed first.
List<Deed> _closable(Device d) =>
    d.held.menu == null ? _offered(d, closed: false) : const [];

Gesture<Deed> _setClosed(
  String name,
  String button, {
  required bool closed,
  Set<String> leadsTo = const {},
}) => Gesture<Deed>(
  name,
  menu: AtMenu.also,
  saves: true,
  leadsTo: leadsTo,
  when: (w, d) =>
      _offered(d, closed: !closed).isNotEmpty ||
      !closed && _closable(d).isNotEmpty,
  window: (d, line) => menuChoice(d, line, find.text(button)),
  headless: (d, line) =>
      d.store.dispatch(SetPollClosed(d.chat, sentId(d, line), closed: closed)),
  deed: (w, d, press) async {
    if (_offered(d, closed: !closed).isEmpty) {
      await _closeFirst(w, d, w.pick(_closable(d)));
    }
    final line = w.pick(_offered(d, closed: !closed));
    w.note('${d.name}: $name "${d.row(line).text}"');
    final seen = d.held.counts(line);
    await w.save(
      d,
      () => press(line),
      () => w.did(d, (closed: closed, seen: seen), on: line),
      anew: () => press(line),
    );
  },
);

final _close = _setClosed(
  'close poll',
  'Close poll',
  closed: true,
  leadsTo: const {'reopen poll', 'vote after closing'},
);
final _reopen = _setClosed('reopen poll', 'Reopen poll', closed: false);

/// Without a link the creator closes a poll, and then [Device] d votes in it.
/// Once the link is back the vote counts, and everyone sees that the numbers
/// were others at the closing. This seldom comes about by itself.
final _lateVote = Gesture<_Press>(
  'late vote',
  apart: true,
  when: (w, d) =>
      !w.across(d).held.busy &&
      w.across(d).held.edit == null &&
      w.across(d).held.menu == null &&
      _stillOpen(w, d).isNotEmpty,
  window: _pressChoice,
  headless: (d, on) => _vote.headless!(d, on),
  deed: (w, d, press) async {
    final creator = w.across(d);
    final line = w.pick(_stillOpen(w, d));
    if (creator.chat != d.chat) await creator.open(d.chat);
    await w.quiet();
    // They may just have read something here.
    w.pass(const Duration(seconds: 1));
    await _closeFirst(w, creator, line);
    final (n, chosen) = _drawVote(w, d, line, d.held.vote(line));
    await press((line, n));
    w.did(d, (choices: chosen), on: line);
    await w.quiet();
    await w.link();
  },
);

/// A choice of a closed poll is pressed. Nothing may come of it, so a dead
/// button is not noticed here. A poll that takes votes too long is.
final _voteAfter = Gesture<_Press>(
  'vote after closing',
  when: (w, d) => _polls(d, closed: true).isNotEmpty || _closable(d).isNotEmpty,
  window: _pressChoice,
  headless: (d, on) => _vote.headless!(d, on),
  deed: (w, d, press) async {
    if (_polls(d, closed: true).isEmpty) {
      await _closeFirst(w, d, w.pick(_closable(d)));
    }
    final line = w.pick(_polls(d, closed: true));
    final (n, _) = _drawVote(w, d, line, d.held.vote(line));
    await press((line, n));
    expect(
      d.page(d.chat),
      d.readable(d.chat),
      reason: 'a closed poll takes no vote',
    );
    await w.quiet();
  },
);

/// Polls of the person at the other device that are open on both.
List<Deed> _stillOpen(World w, Device d) {
  final creator = w.across(d);
  final there = creator.held.lines(d.chat).map((l) => l.first).toSet();
  return [
    if (!creator.held.archived(d.chat))
      for (final l in _polls(d, closed: false))
        if (l.by == creator.held.person &&
            there.contains(l) &&
            !creator.held.damaged.contains(l) &&
            creator.held.text(l) != null &&
            creator.held.ballot(l)?.closed == null)
          l,
  ];
}
