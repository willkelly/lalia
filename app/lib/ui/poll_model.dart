part of 'model.dart';

/// Ask a question. It stays open until the node has saved the poll, so a
/// refusal loses nothing that was typed.
class PollDialog extends Dialog {
  const PollDialog(
    this.chat, {
    this.question = '',
    this.choices = const ['', ''],
    this.several = false,
    this.action,
    this.sent,
    this.error,
  });

  /// More choices or longer texts are refused by Chat.
  static const mostChoices = 20, longestQuestion = 300, longestChoice = 100;

  final String chat;
  final String question;

  /// As typed. An empty one is no choice.
  final List<String> choices;
  final bool several;

  /// The ID of this poll. Asking again with it cannot post it twice.
  final String? action;
  final int? sent;
  final String? error;

  @override
  Object get form => (PollDialog, chat);
  @override
  bool holds(UiState s) => changed || sent != null;

  bool get changed =>
      question.isNotEmpty || choices.any((choice) => choice.isNotEmpty);

  /// Whether choice [index] says the same as one above it.
  bool repeats(int index) {
    final choice = choices[index].trim();
    return choice.isNotEmpty &&
        choices.take(index).any((above) => above.trim() == choice);
  }

  /// What is wrong with the question or with choice [index], if anything.
  String? get questionError => _tooLong(question, longestQuestion);
  String? choiceError(int index) =>
      _tooLong(choices[index], longestChoice) ??
      (repeats(index) ? 'This choice is already in the list.' : null);

  // Counted as Chat counts, where an emoji can be several.
  static String? _tooLong(String text, int most) => text.runes.length > most
      ? '${text.runes.length} of $most characters'
      : null;

  /// There is a question with two choices or more, and nothing is wrong.
  bool get ready =>
      questionError == null &&
      question.trim().isNotEmpty &&
      choices.where((choice) => choice.trim().isNotEmpty).length > 1 &&
      !choices.indexed.any((choice) => choiceError(choice.$1) != null);

  PollDialog _next({
    String? question,
    List<String>? choices,
    bool? several,
    String? action,
    int? sent,
    String? error,
  }) => PollDialog(
    chat,
    question: question ?? this.question,
    choices: choices ?? this.choices,
    several: several ?? this.several,
    action: action,
    sent: sent,
    error: error,
  );

  @override
  Map<String, Object?> toJson() => {
    'dialog': 'poll',
    'chat': chat,
    'question': question,
    'choices': choices,
    'several': several,
    'action': ?action,
    'sent': ?sent,
    'error': ?error,
  };
}

/// My vote in one poll that the core has not answered yet: what was [sent],
/// and what I have chosen since. One vote is under way at a time, so the last
/// choice is also the last vote.
typedef Voting = ({int seq, Set<int> sent, Set<int> want});

extension Polls on UiState {
  bool canAsk(String chat) =>
      coreStopped == null && core.polls && visible(chat) && canSendText(chat);

  /// Whether the person may choose in this poll now.
  bool canVote(Row row) => switch (row.poll) {
    final poll? =>
      !poll.closed &&
          !poll.newer &&
          coreStopped == null &&
          core.polls &&
          row.status != 'rejected' &&
          isMessageId(row.eventId ?? '') &&
          visible(row.chat) &&
          canSendText(row.chat),
    null => false,
  };

  /// Whether the person may close this poll or open it again.
  bool canClose(Row row) =>
      row.poll != null && !row.poll!.newer && core.polls && canChange(row);

  /// What the person has chosen, as far as they know.
  Set<int> myChoices(Row row) =>
      voting[(row.chat, row.eventId ?? '')]?.want ?? _saved(row);

  Set<int> _saved(Row row) => {...?row.poll?.votes[localMember]};
}

/// Who has taken each choice, with my own vote as I last pressed it.
/// [atClose] are the numbers at the closing, if they are others now.
typedef Tally = ({int voters, List<List<String>> names, List<int>? atClose});

extension PollWords on UiState {
  Tally tally(Row row, Poll poll) {
    final mine = myChoices(row);
    final votes = {...poll.votes}..remove(localMember);
    final names = [
      for (var n = 0; n < poll.choices.length; n++)
        [
          if (mine.contains(n)) memberName(localMember),
          ...[
            for (final MapEntry(key: who, value: choices) in votes.entries)
              if (choices.contains(n)) memberName(who),
          ]..sort(),
        ],
    ];
    final seen = poll.closed ? poll.seen : null;
    // A vote of mine that is not saved yet did not arrive after the close.
    int counted(int n) =>
        poll.votes.values.where((choices) => choices.contains(n)).length;
    return (
      voters: votes.length + (mine.isEmpty ? 0 : 1),
      names: names,
      atClose:
          seen != null &&
              poll.choices.indexed.any(
                (n) => seen.elementAtOrNull(n.$1) != counted(n.$1),
              )
          ? seen
          : null,
    );
  }
}

/// How many had chosen [n] when the poll was closed, if it is others now.
String? pollAtClose(Tally tally, int n) =>
    switch (tally.atClose?.elementAtOrNull(n)) {
      final before? => '$before at closing',
      null => null,
    };

/// The line below the choices.
String pollSummary(Poll poll, Tally tally) => poll.closed
    ? tally.atClose == null
          ? 'Closed'
          : 'Closed. Votes that arrived later are counted.'
    : [
        switch (tally.voters) {
          0 => 'Nobody has voted yet',
          1 => '1 person voted',
          final n => '$n people voted',
        },
        if (poll.most > 1) 'Several answers',
      ].join(' · ');

sealed class PollEvent extends UiEvent {
  const PollEvent();
}

class OpenPoll extends PollEvent {
  const OpenPoll(this.chat);
  final String chat;
}

class QuestionChanged extends PollEvent {
  const QuestionChanged(this.question);
  final String question;
}

class ChoiceChanged extends PollEvent {
  const ChoiceChanged(this.index, this.text);
  final int index;
  final String text;
}

class SeveralChanged extends PollEvent {
  const SeveralChanged(this.several);
  final bool several;
}

class SavePoll extends PollEvent {
  const SavePoll();
}

class DiscardPoll extends PollEvent {
  const DiscardPoll();
}

/// A press on choice [index], which takes it or gives it back.
class PressChoice extends PollEvent {
  const PressChoice(this.chat, this.msg, this.index);
  final String chat, msg;
  final int index;
}

class SetPollClosed extends PollEvent {
  const SetPollClosed(this.chat, this.msg, {required this.closed});
  final String chat, msg;
  final bool closed;
}

/// As for the text of a message, only the button gives up what was typed.
void _closePoll(UiState s, PollDialog d) {
  if (d.sent != null) {
    // The way out for the message before it is behind this form.
    if (s.held(d.chat).isNotEmpty) _toChats(s);
    return;
  }
  s.dialog = d.changed
      ? d._next(action: d.action, error: 'Create this poll or discard it.')
      : null;
}

bool _same(Set<int> a, Set<int> b) => a.length == b.length && a.containsAll(b);

void _vote(UiState s, List<Effect> effects, EditKey key, Set<int> want) {
  s.voting[key] = (seq: s.nextSeq, sent: want, want: want);
  final (chat, msg) = key;
  _send(
    s,
    effects,
    Command.vote(
      chat: chat,
      msg: msg,
      choices: want.toList()..sort(),
      opid: _newId(s),
    ),
  );
}

/// The core has saved or refused a vote. Its row now says what counts, and
/// what was pressed since goes out next.
void _voted(
  UiState s,
  int seq, {
  required bool saved,
  required List<Effect> effects,
}) {
  for (final MapEntry(:key, :value) in s.voting.entries.toList()) {
    if (value.seq != seq) continue;
    s.voting.remove(key);
    if (saved && s.coreStopped == null && !_same(value.sent, value.want)) {
      _vote(s, effects, key, value.want);
    }
  }
}

/// The answer to a new poll.
void _pollAnswered(UiState s, PollDialog d, Snapshot snap) {
  final next = snap.alreadySent != null
      // The answer to an earlier version was lost, and then it was changed.
      ? d._next(
          error:
              'An earlier version of this poll was already created. '
              'Create this one as well, or discard it.',
        )
      : switch (snap.error) {
          final error? => d._next(action: d.action, error: error),
          null => null,
        };
  if (next != null && s.dialog != d) {
    final chat = s.labelName(d.chat);
    s.lastError = snap.alreadySent == null
        ? 'The poll in $chat was not created. Open it there with /poll.'
        : 'An earlier version of the poll in $chat was already created. '
              'Open the poll there with /poll to see what is left.';
  }
  s._change(d, next);
}

void _pollEvent(UiState s, PollEvent event, List<Effect> effects) {
  final d = switch (s.dialog) {
    final PollDialog d when d.sent == null => d,
    _ => null,
  };
  switch (event) {
    case OpenPoll(:final chat):
      if (s.dialog == null && s.canAsk(chat)) s.dialog = PollDialog(chat);
    case QuestionChanged(:final question):
      if (d == null || question == d.question) return;
      s.dialog = d._next(question: question, action: d.action);
    case ChoiceChanged(:final index, :final text):
      if (d == null || text == d.choices[index]) return;
      final choices = [...d.choices]..[index] = text;
      // There is always an empty one to go on with.
      if (choices.last.isNotEmpty && choices.length < PollDialog.mostChoices) {
        choices.add('');
      }
      s.dialog = d._next(choices: choices, action: d.action);
    case SeveralChanged(:final several):
      if (d != null) s.dialog = d._next(several: several, action: d.action);
    case DiscardPoll():
      if (d != null) s.dialog = null;
    case SavePoll():
      if (d == null || !d.ready) return;
      if (!s.canAsk(d.chat)) {
        s.dialog = d._next(
          action: d.action,
          error: 'You cannot write in this chat now.',
        );
        return;
      }
      final action = d.action ?? _newId(s);
      s.dialog = d._next(action: action, sent: s.nextSeq);
      _send(
        s,
        effects,
        Command.newPoll(
          chat: d.chat,
          msg: action,
          question: d.question,
          choices: [
            for (final choice in d.choices)
              if (choice.trim().isNotEmpty) choice,
          ],
          several: d.several,
        ),
      );
      if (s.dialog case final PollDialog sent) _closePoll(s, sent);
    case PressChoice(:final chat, :final msg, :final index):
      final row = s._message(chat, msg);
      if (row == null || !s.canVote(row)) return;
      final mine = s.myChoices(row);
      final want = mine.contains(index)
          ? mine.difference({index})
          : {if (row.poll!.most > 1) ...mine, index};
      if (want.length > row.poll!.most) {
        s.lastError =
            'You can choose at most ${row.poll!.most} answers in this poll.';
        return;
      }
      final key = (chat, msg);
      if (s.voting[key] case (:final seq, :final sent, want: _)) {
        s.voting[key] = (seq: seq, sent: sent, want: want);
      } else {
        _vote(s, effects, key, want);
      }
    case SetPollClosed(:final chat, :final msg, :final closed):
      if (s._refuses(chat, msg, s.canClose) case final reason?) {
        s.lastError = reason;
        return;
      }
      _send(
        s,
        effects,
        Command.closePoll(
          chat: chat,
          msg: msg,
          closed: closed,
          opid: _newId(s),
        ),
      );
  }
}
