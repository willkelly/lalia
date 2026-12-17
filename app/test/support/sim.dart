import 'dart:convert';

import 'package:lalia/core/protocol.dart';
import 'package:lalia/core/reference_core.dart';
import 'package:lalia/ui/calendar_time.dart';
import 'package:lalia/ui/model.dart';

/// The UI state machine wired to the reference core, with the core's
/// answers held back until [deliver] so tests control their timing.
class Sim {
  Sim({
    bool start = true,
    this.answers,
    this.calendarTime = (nowMs: 1800000000000, offset: utcOffset),
  }) {
    if (start) {
      fire(const Inject(Command.snapshot()));
      deliverAll();
    }
  }

  late final ReferenceMachine machine = ReferenceMachine();

  /// A paired fixture can also produce pushes after a command receipt.
  final Iterable<Snapshot> Function(Command, int)? answers;
  CalendarMoment calendarTime;
  UiState s = UiState(clientId: 'c');

  /// Answers the core has produced and the UI has not seen yet.
  final List<Snapshot> inFlight = [];

  /// Every answer ever delivered, for replaying stale ones.
  final List<Snapshot> delivered = [];

  /// Every command a [Submit] event has produced.
  final List<Command> submitted = [];

  /// The effects of the most recent [fire].
  List<Effect> effects = const [];

  void fire(UiEvent event) {
    final result = step(s, event, calendarTime: calendarTime);
    s = result.state;
    effects = result.effects;
    for (final e in effects) {
      if (e is SendCommand) {
        if (event is Submit) submitted.add(e.command);
        inFlight.addAll(
          answers?.call(e.command, e.seq) ??
              [machine.handleLine(e.command.encode(e.seq))],
        );
      }
    }
  }

  /// Lose a reply or hold it for delivery after another snapshot.
  Snapshot take([int index = 0]) => inFlight.removeAt(index);

  /// Take the next event for a checked step, remembering it for replay.
  CoreSnapshot receiveAnswer([int index = 0]) {
    final snapshot = take(index);
    delivered.add(snapshot);
    return CoreSnapshot(snapshot);
  }

  void deliver([int index = 0]) => fire(receiveAnswer(index));

  void deliverAll() {
    while (inFlight.isNotEmpty) {
      deliver();
    }
  }

  /// Fires [event] and delivers everything it causes.
  void run(UiEvent event) {
    fire(event);
    deliverAll();
  }

  // Conveniences for scenario tests.

  void type(String chat, String text, {int? caret}) =>
      run(DraftChanged(chat, text, caret ?? text.length, caret ?? text.length));

  void receive(String chat, String id, String text, {String? author}) => run(
    Inject(
      Command.incoming(
        chat: chat,
        id: id,
        author: author ?? (chat.startsWith('@') ? chat.substring(1) : 'mira'),
        text: text,
      ),
    ),
  );

  void online(bool value) => run(Inject(Command.online(value)));

  Conv conv(String chat) => s.conv(chat);
  List<Row> rows(String chat) => s.rowsOf(chat);
  String get json => jsonEncode(s.toJson());
}
