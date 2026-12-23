// The watch room in the window (W03): each row of the flow and its Check
// by tapping and typing, the banners of each state, the keyboard, and
// that nothing overflows or is out of the keyboard's reach.

import 'dart:async';
import 'dart:convert';
import 'dart:ui' show Tristate;

import 'package:flutter/material.dart';
import 'package:flutter/rendering.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:lalia/core/core.dart';
import 'package:lalia/core/protocol.dart';
import 'package:lalia/core/reference_core.dart';
import 'package:lalia/ui/app.dart';
import 'package:lalia/ui/model.dart';
import 'package:lalia/ui/store.dart';
import 'package:lalia/ui/watch.dart';

import 'support/app.dart';
import 'support/room.dart';
import 'support/watch.dart' show watchRetryVectors;

/// Taps what carries [identifier], scrolled into view first.
Future<void> press(WidgetTester tester, String identifier) async {
  await tester.ensureVisible(byId(identifier));
  await tester.pump();
  await tester.tap(byId(identifier));
  // A frame, the timer the shell waits for before it gives the keyboard
  // back, and the frame it asks for, as `click` in `support/app.dart`.
  await tester.pump();
  await tester.pump(Duration.zero);
  await tester.pump();
}

Future<void> action(WidgetTester tester, String op) =>
    press(tester, 'watch-action:$op');

Future<void> simulate(WidgetTester tester, String name) =>
    press(tester, 'sim:$name');

Finder says(String identifier, String text) =>
    find.descendant(of: byId(identifier), matching: find.textContaining(text));

/// The time the surface shows.
String shownTime(WidgetTester tester) =>
    tester.widget<Text>(find.byKey(const ValueKey('watch-time'))).data!;

/// Whether the button of [op] is there and can be pressed.
bool? enabled(WidgetTester tester, String op) {
  final f = find.descendant(
    of: byId('watch-action:$op'),
    matching: find.bySubtype<ButtonStyleButton>(),
  );
  return f.evaluate().isEmpty
      ? null
      : tester.widget<ButtonStyleButton>(f).onPressed != null;
}

/// A core the test speaks for: it sends what the test tells it to.
class Scripted implements Core {
  Scripted({this.simulated = true});

  /// Whether it says it is the simulator; a real core does not.
  final bool simulated;
  final StreamController<Snapshot> out = StreamController.broadcast(sync: true);
  final List<(Command, int)> sent = [];
  final ReferenceMachine _base = ReferenceMachine();

  @override
  Stream<Snapshot> get snapshots => out.stream;

  @override
  void send(Command command, int seq) => sent.add((command, seq));

  /// The watch commands among what was sent.
  List<Command> get watched => [
    for (final (command, _) in sent)
      if (command.op == 'watch') command,
  ];

  /// A snapshot with [watch] as its room, answering [seq] if given.
  void show(
    Map<String, Object?>? watch, {
    int? seq,
    String? error,
    bool available = true,
    bool negotiating = false,
    String? retryError,
    String? retryNotice,
    String? fileError,
  }) => out.add(
    Snapshot.fromJson({
      ..._base.handleLine('{"op":"snapshot"}').toJson(),
      'seq': seq,
      'error': error,
      'error_kind': ?error,
      'file_error': ?fileError,
      'simulated': simulated,
      'watch_chats': null,
      'watch_stream': negotiating
          ? 'negotiating'
          : available
          ? 'ready'
          : 'offline',
      'watch_available': available && !negotiating,
      'watch_can_retry': !available && !negotiating && retryError == null,
      'watch_retry_error': ?retryError,
      'watch_retry_notice': ?retryNotice,
      'watch': watch,
    }),
  );

  @override
  Future<void> close() => out.close();
}

/// A full view as the core sends one, with [changes].
Map<String, Object?> viewWith(Map<String, Object?> changes) {
  final machine = ReferenceMachine();
  machine.handleLine('{"op":"watch_offer"}');
  final room = machine.handleLine('{"op":"snapshot"}').watch!;
  final joined = machine
      .handleLine(Command.watchAction(room, 'join').encode())
      .watch!;
  machine.handleLine(
    Command.watchAction(joined, 'ready', {'target': joined.target}).encode(),
  );
  return {
    ...machine.handleLine('{"op":"snapshot"}').watch!.toJson(),
    ...changes,
  };
}

Future<(Store, Scripted)> pumpScripted(
  WidgetTester tester, {
  bool simulated = true,
  int Function()? clock,
}) async {
  tester.view.devicePixelRatio = 1;
  tester.view.physicalSize = const Size(1280, 800);
  addTearDown(tester.view.reset);
  final core = Scripted(simulated: simulated);
  final store = Store(core, clientId: 't', clock: clock ?? () => 0);
  addTearDown(store.dispose);
  core.show(null);
  await tester.pumpWidget(LaliaApp(store: store));
  await tester.pump();
  return (store, core);
}

void main() {
  // W03, "Watch together".  The flow's rows, as far as this contract has
  // them:
  //
  //   Preview | Choose Join Cinema | In sync | Start at the displayed
  //     group position.
  //   In sync | Choose Pause for me | Paused here | Only the local view
  //     pauses.  Rejoin group playback returns it to In sync.
  //   Joined | Choose Return to chat or close the dialog | Room in strip
  //     | The strip keeps the title and sync status.  Return reopens the
  //     player.
  //   Joined | Choose Leave | No room | Remove the strip.  Keep the
  //     selected chat and its draft.
  //
  // And its Check: "Pause locally, return to chat, switch to @mira, and
  // reopen Cinema.  It should still be paused here.  Rejoin, then leave.
  // Selecting a title alone never starts a session."
  //
  // Not met as written, because the contract differs:
  //  - "Leave | No room": a guest who leaves is back at the host's
  //    preview (`reason: "left"`) until the host ends the room, so the
  //    invitation returns to the conversation, now as "Join again".  The
  //    strip is removed and the chat and draft are kept, as the row says.
  //  - "Confirming the switch leaves any other room": a pair has one
  //    room, and the core refuses a second (`room_active`), so there is
  //    no other room to switch from; hosting is offered only once the
  //    room there was is over.
  //  - "Browse media ... Audiobooks, E-books, TV shows or Movies" and
  //    "Read sample": the contract has no collection; three sample
  //    titles stand in for it.
  testWidgets('W03: join at the group position, pause here, return to chat, '
      'switch to @mira, reopen, rejoin, leave', (tester) async {
    final handle = tester.ensureSemantics();
    var now = 0;
    final store = await pumpApp(tester, clock: () => now);
    await tester.tap(byId('chat:#dev'));
    await tester.pump();
    await tester.enterText(composer('#dev'), 'half a thought');
    await tester.pump();

    // The invitation arrives in its conversation and takes nothing over.
    await simulate(tester, 'watch-offer');
    expect(byId('watch'), findsNothing);
    expect(byId('watch-chip'), findsNothing);
    expect(
      says('watch-invite:#dev', 'Mira is watching Alpine Light · 12:48'),
      findsOneWidget,
    );
    expect(typingIn(tester), ['#dev']);
    expect(store.state.conv('#dev').draft, 'half a thought');

    // Preview -> Join -> In sync, at the displayed group position.
    await action(tester, 'join');
    expect(byId('watch'), findsOneWidget);
    expect(byId('watch-invite:#dev'), findsNothing);
    expect(byId('watch-chip'), findsNothing);
    expect(says('watch-status', 'In sync · 2 watching'), findsOneWidget);
    expect(find.text('Mira controls playback'), findsOneWidget);
    expect(shownTime(tester), '12:48 / 28:10');
    expect(byId('watch-member:mira'), findsNothing);
    await press(tester, 'watch-viewers');
    expect(
      says('watch-member:mira', 'Mira · controls playback'),
      findsOneWidget,
    );
    expect(says('watch-member:will', 'You · in sync'), findsOneWidget);
    await press(tester, 'watch-viewers');
    // The simulator's clock moves only when told to: time passing on
    // this device moves nothing, and the simulator's ten seconds do.
    now += 5000;
    await tester.pump();
    expect(shownTime(tester), '12:48 / 28:10');
    await simulate(tester, 'watch-advance');
    expect(shownTime(tester), '12:58 / 28:10');
    // A guest's bar shows and does not seek; nothing plays or pauses
    // for everyone.
    expect(find.byType(Slider), findsNothing);
    expect(byId('watch-action:play'), findsNothing);
    expect(byId('watch-action:pause'), findsNothing);
    checkReach(tester, 'watch', 'in sync');

    // In sync -> Pause for me -> Paused here: only the local view.
    await action(tester, 'pause_for_me');
    expect(says('watch-status', 'Paused here'), findsOneWidget);
    expect(byId('watch-group'), findsOneWidget);
    expect(shownTime(tester), '12:58 / 28:10');
    now += 60000;
    await tester.pump();
    expect(shownTime(tester), '12:58 / 28:10');
    expect(store.state.core.watch!.playing, isTrue);

    // Joined -> Return to chat -> Room in strip, with title and status.
    await action(tester, 'close');
    expect(byId('watch'), findsNothing);
    expect(
      tester.getSemantics(byId('watch-chip')).label,
      contains('Alpine Light · Paused here'),
    );
    expect(typingIn(tester), ['#dev']);
    checkReach(tester, 'watch-chip', 'chip');

    // ... switch to @mira ...
    await tester.tap(byId('chat:@mira'));
    await tester.pump();
    await tester.pump();
    expect(store.state.activeChat, '@mira');
    expect(byId('watch-chip'), findsOneWidget);

    // ... and reopen Cinema.  It should still be paused here.
    await press(tester, 'watch-chip');
    expect(byId('watch'), findsOneWidget);
    expect(says('watch-status', 'Paused here'), findsOneWidget);
    expect(shownTime(tester), '12:58 / 28:10');
    expect(store.state.core.watch!.status, 'paused_here');

    // Rejoin, back to In sync with the group ...
    await action(tester, 'rejoin');
    expect(says('watch-status', 'In sync'), findsOneWidget);
    expect(byId('watch-group'), findsNothing);
    expect(byId('watch-banner'), findsNothing);

    // ... then leave: no strip, the chat and the draft as they were.
    await action(tester, 'leave');
    expect(byId('watch'), findsNothing);
    expect(byId('watch-chip'), findsNothing);
    expect(store.state.activeChat, '@mira');
    expect(typingIn(tester), ['@mira']);
    expect(store.state.conv('#dev').draft, 'half a thought');
    await tester.tap(byId('chat:#dev'));
    await tester.pump();
    await tester.pump();
    expect(
      tester.widget<TextField>(composer('#dev')).controller!.text,
      'half a thought',
    );
    // Mira is still watching: the invitation is back, to join again.
    expect(says('watch-invite:#dev', 'Mira is watching'), findsOneWidget);
    expect(says('watch-action:join', 'Join again'), findsOneWidget);
    await action(tester, 'dismiss');
    expect(byId('watch-action:join'), findsNothing);
    expect(says('watch-action:reopen', 'Reopen preview'), findsOneWidget);
    handle.dispose();
  });

  // doc/sim-watch.md: "To check local pause, offer, join and report
  // ready.  Send `pause_for_me` at 768000 ms, switch to `@mira`, then
  // advance 5000 ms.  The room remains `paused_here` at 768000 while the
  // group reaches 773000.  `rejoin` follows the group again; report ready
  // for the new target.  `leave` returns you to preview.  `dismiss` hides
  // it without ending Mira's room."  The bar's button advances ten
  // seconds, so the group reaches 778000.
  testWidgets('the simulator\'s check of pausing here, by its own clock', (
    tester,
  ) async {
    final store = await pumpApp(tester);
    await tester.tap(byId('chat:#dev'));
    await tester.pump();
    await simulate(tester, 'watch-offer');
    await action(tester, 'join');
    // Ready was reported for the target without being asked.
    expect(store.state.core.watch!.status, 'in_sync');
    await action(tester, 'pause_for_me');
    await tester.tap(byId('chat:@mira'));
    await tester.pump();
    await simulate(tester, 'watch-advance');
    final paused = store.state.core.watch!;
    expect(paused.status, 'paused_here');
    expect(paused.positionMs, 768000);
    expect(paused.groupPositionMs, 778000);
    expect(shownTime(tester), '12:48 / 28:10');
    expect(says('watch-status', 'Paused here'), findsOneWidget);
    await action(tester, 'rejoin');
    expect(store.state.core.watch!.status, 'in_sync');
    expect(shownTime(tester), '12:58 / 28:10');
    await action(tester, 'leave');
    expect(store.state.core.watch!.status, 'preview');
    await tester.tap(byId('chat:#dev'));
    await tester.pump();
    await action(tester, 'dismiss');
    expect(store.state.core.watch!.status, 'dismissed');
    expect(store.state.core.watch!.host, 'mira');
    expect(byId('watch-chip'), findsNothing);
  });

  testWidgets('W03: selecting a title alone never starts a session; hosting '
      'one, and ending it for everyone', (tester) async {
    final handle = tester.ensureSemantics();
    final store = await pumpApp(tester);
    final sent = store.state.nextSeq;
    await press(tester, 'watch-open:#general');
    expect(byId('watch'), findsOneWidget);
    expect(find.text('Choose what to watch together'), findsOneWidget);
    // Nothing can be started before a title is chosen.
    expect(enabled(tester, 'host'), isFalse);
    await press(tester, 'watch-title:collection%3A7');
    expect(store.state.nextSeq, sent);
    expect(store.state.core.watch, isNull);
    expect(byId('watch-chip'), findsNothing);
    expect(enabled(tester, 'host'), isTrue);
    checkReach(tester, 'watch', 'choosing');
    // Going back to the chat lets the choice go.
    await action(tester, 'close');
    expect(store.state.nextSeq, sent);
    expect(store.state.core.watch, isNull);
    await press(tester, 'watch-open');
    expect(enabled(tester, 'host'), isFalse);

    await press(tester, 'watch-title:collection%3A7');
    await action(tester, 'host');
    final room = store.state.core.watch!;
    expect(room.title, 'Forest at dusk');
    expect(room.chat, '#general');
    expect(says('watch-status', 'In sync · 1 watching'), findsOneWidget);
    expect(shownTime(tester), '00:00 / 28:10');
    expect(find.text('You control playback'), findsOneWidget);
    // The host's leaving is everyone's.
    expect(says('watch-action:leave', 'End for everyone'), findsOneWidget);
    expect(find.byType(Slider), findsOneWidget);

    await simulate(tester, 'watch-join');
    expect(says('watch-status', 'In sync · 2 watching'), findsOneWidget);
    // Mira asks for control; it is the host's to give, and to take back.
    await simulate(tester, 'watch-request');
    expect(find.text('Mira asks for control.'), findsOneWidget);
    await action(tester, 'grant');
    expect(find.text('Mira controls playback'), findsOneWidget);
    expect(find.text('Mira asks for control.'), findsNothing);
    expect(find.byType(Slider), findsNothing);
    expect(byId('watch-action:play'), findsNothing);
    await action(tester, 'reclaim');
    expect(find.text('You control playback'), findsOneWidget);
    await simulate(tester, 'watch-request');
    await action(tester, 'decline');
    expect(find.text('Mira asks for control.'), findsNothing);
    expect(store.state.core.watch!.canControl, isTrue);

    await action(tester, 'leave');
    expect(byId('watch'), findsNothing);
    expect(byId('watch-chip'), findsNothing);
    expect(store.state.core.watch, isNull);
    handle.dispose();
  });

  testWidgets('a guest asks for control, uses it and gives it back', (
    tester,
  ) async {
    final store = await pumpApp(tester);
    await tester.tap(byId('chat:#dev'));
    await tester.pump();
    await simulate(tester, 'watch-offer');
    await action(tester, 'join');
    await action(tester, 'request');
    expect(says('watch-action:cancel', 'Cancel request'), findsOneWidget);
    await press(tester, 'watch-viewers');
    expect(says('watch-member:will', 'asks for control'), findsOneWidget);
    await action(tester, 'cancel');
    await action(tester, 'request');
    await simulate(tester, 'watch-grant');
    expect(find.text('You control playback'), findsOneWidget);
    expect(find.byTooltip('Pause for everyone'), findsOneWidget);
    expect(byId('watch-action:play'), findsNothing);
    expect(find.byTooltip('Pause for me'), findsOneWidget);
    await action(tester, 'pause_for_me');
    expect(store.state.core.watch!.status, 'paused_here');
    expect(store.state.core.watch!.playing, isTrue);
    expect(byId('watch-group'), findsOneWidget);
    expect(find.byTooltip('Pause for everyone'), findsOneWidget);
    expect(byId('watch-action:pause_for_me'), findsNothing);
    await simulate(tester, 'watch-advance');
    await action(tester, 'rejoin');
    expect(store.state.core.watch!.status, 'in_sync');
    expect(shownTime(tester), '12:58 / 28:10');
    await action(tester, 'pause');
    expect(store.state.core.watch!.playing, isFalse);
    expect(find.byTooltip('Play for everyone'), findsOneWidget);
    expect(byId('watch-action:pause'), findsNothing);
    expect(byId('watch-action:pause_for_me'), findsNothing);
    await action(tester, 'play');
    expect(store.state.core.watch!.playing, isTrue);
    expect(find.byTooltip('Pause for me'), findsOneWidget);
    await action(tester, 'set_rate');
    await tester.pumpAndSettle();
    expect(store.state.core.watch!.rateMilli, 1000);
    await tester.tap(find.text('1.5×'));
    await tester.pumpAndSettle();
    expect(store.state.core.watch!.rateMilli, 1500);
    expect(says('watch-action:set_rate', '1.5×'), findsOneWidget);
    // Dragging the bar sends one seek, when it is let go.
    final before = store.state.nextSeq;
    await tester.ensureVisible(find.byType(Slider));
    await tester.pump();
    final bar = tester.getRect(find.byType(Slider));
    final drag = await tester.startGesture(
      bar.centerLeft + const Offset(30, 0),
    );
    await drag.moveTo(bar.center);
    await tester.pump();
    await drag.moveTo(bar.center + const Offset(40, 0));
    await tester.pump();
    expect(store.state.nextSeq, before);
    expect(store.watch.scrub, isNotNull);
    await drag.up();
    await tester.pump();
    await tester.pump();
    // The seek, and the new target reported ready.
    expect(store.state.nextSeq, before + 2);
    expect(store.watch.scrub, isNull);
    expect(store.state.core.watch!.positionMs, greaterThan(845000));
    expect(store.state.core.watch!.status, 'in_sync');
    await action(tester, 'release');
    expect(find.text('Mira controls playback'), findsOneWidget);
  });

  testWidgets('Space and the arrows act on the surface only as far as the '
      'room offers', (tester) async {
    final handle = tester.ensureSemantics();
    final store = await pumpApp(tester);
    // As the host: Space plays and pauses for everyone, arrows seek.
    await press(tester, 'watch-open:#general');
    await press(tester, 'watch-title:collection%3A42');
    await action(tester, 'host');
    // A click on the surface is a click on nothing: the keyboard stays
    // in the composer.  Tab brings it to the surface.
    await press(tester, 'watch-surface');
    expect(typingIn(tester), ['#general']);
    await tabTo(tester, 'watch-surface');
    expect(typingIn(tester), isEmpty);
    expect(
      tester
          .getSemantics(byId('watch-surface'))
          .getSemanticsData()
          .flagsCollection
          .isFocused,
      Tristate.isTrue,
    );
    await pressKey(tester, LogicalKeyboardKey.space);
    expect(store.state.core.watch!.playing, isTrue);
    expect(store.state.conv('#general').draft, '');
    await pressKey(tester, LogicalKeyboardKey.space);
    expect(store.state.core.watch!.playing, isFalse);
    await tester.sendKeyEvent(LogicalKeyboardKey.arrowRight);
    await tester.sendKeyEvent(LogicalKeyboardKey.arrowRight);
    await tester.pump();
    expect(store.state.core.watch!.positionMs, 2 * seekStepMs);
    await tester.sendKeyEvent(LogicalKeyboardKey.arrowLeft);
    await tester.pump();
    expect(store.state.core.watch!.positionMs, seekStepMs);
    expect(shownTime(tester), '00:10 / 28:10');
    // Never before the start.
    await tester.sendKeyEvent(LogicalKeyboardKey.arrowLeft);
    await tester.sendKeyEvent(LogicalKeyboardKey.arrowLeft);
    await tester.pump();
    expect(store.state.core.watch!.positionMs, 0);
    await action(tester, 'leave');
    // Closing gives the keyboard back to the conversation.
    expect(typingIn(tester), ['#general']);

    // As a guest: Space pauses only here, and the arrows do nothing.
    await simulate(tester, 'watch-offer');
    await press(tester, 'watch-open');
    await action(tester, 'join');
    await tabTo(tester, 'watch-surface');
    final sent = store.state.nextSeq;
    await tester.sendKeyEvent(LogicalKeyboardKey.arrowRight);
    await tester.pump();
    expect(store.state.nextSeq, sent);
    await pressKey(tester, LogicalKeyboardKey.space);
    expect(store.state.core.watch!.status, 'paused_here');
    expect(store.state.core.watch!.playing, isTrue);
    await pressKey(tester, LogicalKeyboardKey.space);
    await tester.pump();
    expect(store.state.core.watch!.status, 'in_sync');
    handle.dispose();
  });

  testWidgets('interruption, the host ending and the end of the media each '
      'say what happened and what can be done', (tester) async {
    var now = 0;
    final store = await pumpApp(tester, clock: () => now);
    await tester.tap(byId('chat:#dev'));
    await tester.pump();
    await simulate(tester, 'watch-offer');
    await action(tester, 'join');

    // The media runs out: the room stays, and says so.
    now += 922000;
    await tester.pump();
    expect(shownTime(tester), '12:48 / 28:10');
    await simulate(tester, 'watch-finish');
    expect(shownTime(tester), '28:10 / 28:10');
    expect(find.text('The end'), findsOneWidget);
    expect(store.state.core.watch!.endedAtEnd, isTrue);
    expect(says('watch-banner', 'The end.'), findsOneWidget);
    expect(says('watch-status', 'In sync'), findsOneWidget);

    // The connection drops: the room is interrupted, and only asking
    // for the connection again is offered besides putting it away.
    await simulate(tester, 'watch-drop');
    expect(says('watch-status', 'Interrupted'), findsOneWidget);
    expect(says('watch-banner', 'The connection was lost'), findsOneWidget);
    expect(enabled(tester, 'retry'), isTrue);
    expect(byId('watch-action:leave'), findsNothing);
    expect(byId('watch-action:pause_for_me'), findsNothing);
    await action(tester, 'close');
    expect(
      tester.getSemantics(byId('watch-chip')).label,
      contains('Alpine Light · Interrupted'),
    );
    await press(tester, 'watch-chip');
    await action(tester, 'retry');
    expect(byId('watch-action:retry'), findsNothing);
    // Mira hosted, and may still resume: hosting here is an offer to
    // her, and its refusal says what to ask of her.
    expect(says('watch-action:host', 'Offer to host'), findsOneWidget);
    expect(says('watch-action:dismiss', 'Dismiss'), findsOneWidget);
    await action(tester, 'host');
    await press(tester, 'watch-title:collection%3A19');
    expect(says('watch-action:host', 'Offer to host'), findsOneWidget);
    await action(tester, 'host');
    expect(
      says(
        'watch-error',
        'The other side still has a room. Ask them to dismiss or resume it.',
      ),
      findsOneWidget,
    );
    expect(find.textContaining('Refused'), findsNothing);
    await press(tester, 'watch-dismiss');
    expect(byId('watch-error'), findsNothing);
    await action(tester, 'dismiss');
    expect(store.state.core.watch, isNull);
    expect(byId('watch-chip'), findsNothing);

    // Mira hosts anew and then ends it.
    await simulate(tester, 'watch-offer');
    await action(tester, 'join');
    await simulate(tester, 'watch-end');
    expect(says('watch-status', 'Ended'), findsOneWidget);
    expect(says('watch-banner', 'Mira ended the room.'), findsOneWidget);
    expect(byId('watch-action:leave'), findsNothing);
    expect(says('watch-action:host', 'Watch something else'), findsOneWidget);
    await action(tester, 'dismiss');
    expect(byId('watch'), findsNothing);
    expect(byId('watch-chip'), findsNothing);
  });

  testWidgets('a host whose room was interrupted asks for the connection and '
      'resumes where it stopped', (tester) async {
    final store = await pumpApp(tester);
    await press(tester, 'watch-open:#general');
    await press(tester, 'watch-title:collection%3A42');
    await action(tester, 'host');
    await simulate(tester, 'watch-join');
    await action(tester, 'play');
    await simulate(tester, 'watch-advance');
    expect(shownTime(tester), '00:10 / 28:10');
    await simulate(tester, 'watch-drop');
    expect(says('watch-banner', 'The room is paused'), findsOneWidget);
    expect(byId('watch-action:resume'), findsNothing);
    await action(tester, 'retry');
    expect(says('watch-banner', 'can be resumed'), findsOneWidget);
    // Putting one's own room away gives up resuming it, and says so.
    expect(says('watch-action:dismiss', 'Discard room'), findsOneWidget);
    expect(says('watch-action:host', 'Host again'), findsOneWidget);
    final old = store.state.core.watch!.session;
    await action(tester, 'resume');
    expect(store.state.core.watch!.session, isNot(old));
    expect(says('watch-status', 'In sync · 1 watching'), findsOneWidget);
    expect(shownTime(tester), '00:10 / 28:10');
  });

  // doc/watch.md, "Use `watch_stream` independently of chat
  // connectivity": while `negotiating`, "Show **Stop connecting**
  // (`abandon`) even with `watch:null`"; `offline` offers Retry;
  // `ready` the room's controls, or hosting.
  testWidgets('a connection being set up can be waited for or given up, '
      'with a room and without', (tester) async {
    final store = await pumpApp(tester);
    await simulate(tester, 'watch-stall');
    expect(store.state.core.watchStream, 'negotiating');
    await press(tester, 'watch-open:#general');
    expect(says('watch-status', 'Connecting'), findsOneWidget);
    expect(says('watch-banner', 'Connecting for watching'), findsOneWidget);
    expect(find.text('Choose what to watch together'), findsNothing);
    expect(byId('watch-action:host'), findsNothing);
    expect(byId('watch-action:retry'), findsNothing);
    expect(says('watch-action:abandon', 'Stop connecting'), findsOneWidget);
    await action(tester, 'abandon');
    expect(store.state.core.watchStream, 'offline');
    expect(says('watch-status', 'Not connected'), findsOneWidget);
    expect(byId('watch-action:abandon'), findsNothing);
    await action(tester, 'retry');
    expect(says('watch-status', 'No room'), findsOneWidget);
    expect(byId('watch-action:abandon'), findsNothing);
    expect(byId('watch-error'), findsNothing);

    // With a room: it is interrupted and kept while the stream comes.
    await press(tester, 'watch-title:collection%3A42');
    await action(tester, 'host');
    await simulate(tester, 'watch-stall');
    expect(says('watch-status', 'Interrupted'), findsOneWidget);
    expect(
      says('watch-banner', 'while it is connecting again'),
      findsOneWidget,
    );
    expect(byId('watch-action:retry'), findsNothing);
    expect(byId('watch-action:resume'), findsNothing);
    expect(enabled(tester, 'abandon'), isTrue);
    expect(enabled(tester, 'dismiss'), isTrue);
    await simulate(tester, 'watch-ready');
    expect(byId('watch-action:abandon'), findsNothing);
    expect(says('watch-banner', 'can be resumed'), findsOneWidget);
    // Given up instead, the room is still there to resume later.
    await simulate(tester, 'watch-stall');
    await action(tester, 'abandon');
    expect(says('watch-status', 'Interrupted'), findsOneWidget);
    await action(tester, 'retry');
    await action(tester, 'resume');
    expect(store.state.core.watch!.status, 'in_sync');
  });

  group('shared watch retry snapshots', () {
    final vectors = watchRetryVectors();
    const old =
        'The other side’s version of Lalia is too old to reconnect '
        'Watch together independently. Ask them to update Lalia. '
        'Chat and file sharing can continue.';
    const offline = 'Watching together is not connected.';
    // Standing banner, separate watch error, enabled retry (null if absent).
    const cases = {
      'unsupported': (old, null, null),
      'unsupported_later': (old, null, null),
      'busy_reply': (
        'Connecting for watching together…',
        'Watch together is already connecting.',
        null,
      ),
      'unrelated': (offline, null, true),
      'disconnected': (
        offline,
        'The connection was lost while reconnecting Watch together.',
        true,
      ),
      'busy': (offline, 'The other side is busy. Try again later.', true),
    };
    test('each vector has a screen expectation', () {
      expect(cases.keys, unorderedEquals(vectors.keys));
    });
    for (final name in cases.keys) {
      testWidgets(name, (tester) async {
        final (store, core) = await pumpScripted(tester, simulated: false);
        if (name == 'busy_reply') {
          core.show(null, available: false);
          await tester.pump();
        }
        await press(tester, 'watch-open:#general');
        final snapshot = Snapshot.decode(
          jsonEncode({
            ...store.state.core.toJson(),
            'rev': store.state.core.rev + 1,
            'online': true,
            ...vectors[name]!,
            // Match this store's retry, independent of the wire story's length.
            if (name == 'busy_reply') 'seq': store.state.nextSeq,
          }),
        );
        if (name == 'busy_reply') {
          await action(tester, 'retry');
        }
        core.out.add(snapshot);
        await tester.pump();
        final (banner, error, retry) = cases[name]!;
        expect(textIn('watch-banner', banner), findsOneWidget);
        if (error == null) {
          expect(byId('watch-error'), findsNothing);
        } else {
          expect(textIn('watch-error', error), findsOneWidget);
        }
        expect(enabled(tester, 'retry'), retry);
        expect(enabled(tester, 'abandon'), name == 'busy_reply' ? true : null);
        expect(store.watch.outstanding, isEmpty);
        expect(store.state.lastError, name == 'unrelated' ? 'busy' : null);
        expect(
          find.text('Problem: busy'),
          name == 'unrelated' ? findsOneWidget : findsNothing,
        );
      });
    }
  });

  testWidgets('an older peer cannot retry watch on this connection, even '
      'after the room goes away', (tester) async {
    final (store, core) = await pumpScripted(tester, simulated: false);
    final interrupted = viewWith({
      'status': 'interrupted',
      'online': false,
      'controls': ['dismiss', 'retry'],
    });
    core.show(interrupted, available: false);
    await tester.pump();
    await press(tester, 'watch-chip');
    await action(tester, 'retry');
    core.show(
      {
        ...interrupted,
        'controls': ['dismiss', 'abandon'],
      },
      seq: core.sent.last.$2,
      negotiating: true,
    );
    await tester.pump();
    expect(enabled(tester, 'abandon'), isTrue);
    expect(store.watch.outstanding, isEmpty);
    core.show(
      interrupted,
      available: false,
      error: 'unsupported',
      retryError: 'unsupported',
      retryNotice: 'unsupported',
      fileError: 'storage',
    );
    await tester.pump();
    final old = says('watch-banner', 'too old to reconnect');
    expect(old, findsOneWidget);
    expect(says('watch-banner', 'independently'), findsOneWidget);
    expect(says('watch-banner', 'Ask them to update Lalia'), findsOneWidget);
    expect(says('watch-banner', 'until it is back'), findsNothing);
    expect(byId('watch-error'), findsNothing);
    expect(store.state.lastError, isNull);
    expect(store.state.fileNotice, contains('storage'));
    expect(enabled(tester, 'retry'), isNull);
    expect(enabled(tester, 'dismiss'), isTrue);
    await action(tester, 'close');
    core.show(interrupted, available: false, retryError: 'unsupported');
    await tester.pump();
    await press(tester, 'watch-chip');
    expect(old, findsOneWidget);
    store.watching(const ActionPressed('retry', nowMs: 0));
    expect(core.watched, hasLength(1));
    await action(tester, 'dismiss');
    core.show(
      null,
      seq: core.sent.last.$2,
      available: false,
      retryError: 'unsupported',
    );
    await tester.pump();
    await press(tester, 'watch-open:#general');
    expect(old, findsOneWidget);
    expect(enabled(tester, 'retry'), isNull);

    // The same capability accompanies unrelated failures.
    core.show(
      null,
      error: 'unsupported',
      available: false,
      retryError: 'unsupported',
    );
    await tester.pump();
    expect(find.text('Problem: unsupported'), findsOneWidget);
    expect(old, findsOneWidget);
    core.show(
      null,
      seq: 50,
      error: 'unknown chat',
      available: false,
      retryError: 'unsupported',
      fileError: 'storage',
    );
    await tester.pump();
    expect(find.textContaining('Refused: unknown chat'), findsOneWidget);
    expect(store.state.fileNotice, contains('storage'));
    core.show(
      null,
      error: 'file_busy',
      fileError: 'file_busy',
      available: false,
      retryError: 'unsupported',
    );
    await tester.pump();
    expect(find.textContaining('Another file is being read'), findsOneWidget);
    expect(old, findsOneWidget);
    expect(byId('watch-error'), findsNothing);
    core.show(null, negotiating: true);
    await tester.pump();
    expect(old, findsNothing);
    expect(enabled(tester, 'abandon'), isTrue);
    core.show(null, available: false);
    await tester.pump();
    expect(enabled(tester, 'retry'), isTrue);
    expect(core.watched, hasLength(2));
  });

  testWidgets('an unsolicited busy probe offers retry; a retry racing '
      'negotiation waits for it instead', (tester) async {
    final (store, core) = await pumpScripted(tester, simulated: false);
    core.show(null, available: false);
    await tester.pump();
    await press(tester, 'watch-open:#general');
    await action(tester, 'retry');
    core.show(null, seq: core.sent.last.$2, negotiating: true);
    core.show(null, error: 'busy', retryNotice: 'busy', available: false);
    await tester.pump();
    final busy = says('watch-error', 'other side is busy');
    expect(busy, findsOneWidget);
    expect(store.state.lastError, isNull);
    expect(enabled(tester, 'retry'), isTrue);
    expect(core.watched, hasLength(1));
    // Activity in chat is neither a retry nor an answer to one.
    core.show(null, seq: 55, available: false, error: 'busy');
    await tester.pump();
    expect(find.textContaining('Refused: busy'), findsOneWidget);
    expect(busy, findsOneWidget);
    await action(tester, 'retry');
    core.show(null, seq: core.sent.last.$2, negotiating: true, error: 'busy');
    await tester.pump();
    expect(busy, findsNothing);
    expect(says('watch-error', 'already connecting'), findsOneWidget);
    expect(enabled(tester, 'retry'), isNull);
    expect(enabled(tester, 'abandon'), isTrue);
    core.show(null);
    await tester.pump();
    expect(byId('watch-error'), findsNothing);
    expect(core.watched, hasLength(2));
  });

  testWidgets('only marked probe failures belong to Watch together', (
    tester,
  ) async {
    final (store, core) = await pumpScripted(tester, simulated: false);
    await press(tester, 'watch-open:#general');
    for (final (code, message) in [
      ('disconnected', 'connection was lost while reconnecting'),
      ('future', 'Could not reconnect Watch together (future)'),
    ]) {
      // The same error without the marker (including on an older core)
      // belongs to chat. A subsequent probe must not hide it.
      core.show(null, error: code, available: false);
      await tester.pump();
      expect(byId('watch-error'), findsNothing);
      expect(store.state.lastError, code);
      core.show(null, error: code, retryNotice: code, available: false);
      await tester.pump();
      expect(says('watch-error', message), findsOneWidget);
      expect(store.state.lastError, code);
      expect(enabled(tester, 'retry'), isTrue);
      core.show(null, negotiating: true);
      await tester.pump();
      expect(byId('watch-error'), findsNothing);
    }
    expect(core.watched, isEmpty);
  });

  // doc/watch.md: a peer that observes the deliberate stop sees
  // `status:"interrupted"` with `reason:"peer_escaped"`; and 'Show
  // "Your peer wants to host" with the normal `dismiss` and `resume`
  // choices.'
  testWidgets('the other side stopping is said, and so is its offer to host '
      'over the room it left', (tester) async {
    final store = await pumpApp(tester);
    await press(tester, 'watch-open:#general');
    await press(tester, 'watch-title:collection%3A42');
    await action(tester, 'host');
    await simulate(tester, 'watch-join');
    await simulate(tester, 'watch-escape');
    expect(store.state.core.watch!.reason, 'peer_escaped');
    expect(says('watch-status', 'Interrupted'), findsOneWidget);
    expect(says('watch-banner', 'Mira stopped watching.'), findsOneWidget);
    expect(says('watch-banner', 'connection was lost'), findsNothing);
    await action(tester, 'retry');
    expect(says('watch-banner', 'wants to host'), findsNothing);
    await simulate(tester, 'watch-offer');
    expect(store.state.core.watch!.peerWantsToHost, isTrue);
    expect(store.state.core.watch!.title, 'Alpine Light');
    expect(says('watch-banner', 'Mira wants to host.'), findsOneWidget);
    expect(enabled(tester, 'resume'), isTrue);
    expect(enabled(tester, 'dismiss'), isTrue);
    // Keeping one's own room.
    await action(tester, 'resume');
    expect(says('watch-status', 'In sync · 1 watching'), findsOneWidget);
    expect(says('watch-banner', 'wants to host'), findsNothing);
  });

  // doc/watch.md: "`watch_chats`: eligible conversation IDs in
  // directory order.  Only show hosting in these chats."
  testWidgets('the way in is only where the core says a room can be hosted', (
    tester,
  ) async {
    final store = await pumpApp(tester);
    expect(store.state.core.watchChats, isNot(contains('@noah')));
    expect(byId('watch-open:#general'), findsOneWidget);
    expect(byId('watch-open'), findsOneWidget);
    await tester.tap(byId('chat:@noah'));
    await tester.pump();
    await tester.pump();
    expect(store.state.activeChat, '@noah');
    expect(find.bySemanticsIdentifier(RegExp('^watch-open')), findsNothing);
    // A room there is can still be returned to from anywhere.
    await simulate(tester, 'watch-offer');
    expect(byId('watch-open'), findsOneWidget);
    await press(tester, 'watch-open');
    expect(byId('watch'), findsOneWidget);
    expect(says('watch-action:join', 'Join'), findsOneWidget);
    await tester.tap(byId('chat:@mira'));
    await tester.pump();
    await tester.pump();
    expect(byId('watch-open:@mira'), findsOneWidget);

    // A core that does not say where: any chat may be tried.
    final (_, core) = await pumpScripted(tester);
    core.show(null);
    await tester.pump();
    expect(byId('watch-open:#general'), findsOneWidget);
    // And one that says nowhere offers no way in at all.
    core.out.add(
      Snapshot.fromJson({
        ...ReferenceMachine().handleLine('{"op":"snapshot"}').toJson(),
        'watch_chats': const <String>[],
      }),
    );
    await tester.pump();
    expect(find.bySemanticsIdentifier(RegExp('^watch-open')), findsNothing);
  });

  // The titles are a sample: nobody on a real core is to think they
  // are picking media that exists.
  testWidgets('with a real core there are no titles: the panel says how a '
      'room is hosted', (tester) async {
    await pumpScripted(tester, simulated: false);
    await press(tester, 'watch-open:#general');
    expect(find.bySemanticsIdentifier(RegExp('^watch-title')), findsNothing);
    expect(byId('watch-action:host'), findsNothing);
    expect(
      textIn(
        'watch-hint',
        'To watch a video together, choose "Watch together" on its file in '
            'this conversation. The file has to be on this device.',
      ),
      findsOneWidget,
    );
  });

  testWidgets('with the simulator the titles are offered as they were', (
    tester,
  ) async {
    const choose = 'Choose what to watch together';
    final (simulated, _) = await pumpScripted(tester);
    await press(tester, 'watch-open:#general');
    expect(find.text(choose), findsOneWidget);
    expect(byId('watch-hint'), findsNothing);
    expect(watchView(simulated.watch, nowMs: 0).titlesLine, choose);
  });

  testWidgets('with no connection for watching, the way in offers to ask '
      'for one', (tester) async {
    final store = await pumpApp(tester);
    await simulate(tester, 'watch-drop');
    await press(tester, 'watch-open:#general');
    expect(says('watch-status', 'Not connected'), findsOneWidget);
    expect(find.text('Choose what to watch together'), findsNothing);
    expect(byId('watch-action:host'), findsNothing);
    await action(tester, 'retry');
    expect(store.state.core.watchAvailable, isTrue);
    expect(says('watch-status', 'No room'), findsOneWidget);
    expect(find.text('Choose what to watch together'), findsOneWidget);
  });

  testWidgets('a command the other side has not answered disables '
      'everything but the way out', (tester) async {
    final (store, core) = await pumpScripted(tester);
    core.show(viewWith({'status': 'in_sync'}));
    await tester.pump();
    store.watching(const PanelOpened());
    await tester.pump();
    expect(enabled(tester, 'leave'), isTrue);
    expect(byId('watch-action:escape'), findsNothing);
    await action(tester, 'leave');
    final (command, seq) = core.sent.last;
    expect(command.args['action'], {'op': 'leave'});
    // The core has passed it on and waits, as the paired driver does.
    core.show(
      viewWith({
        'status': 'in_sync',
        'pending': true,
        'controls': ['pause_for_me', 'escape'],
      }),
    );
    await tester.pump();
    expect(find.text('Waiting for Mira…'), findsOneWidget);
    // What is this device's alone does not wait.
    expect(find.byTooltip('Pause for me').hitTestable(), findsOneWidget);
    expect(byId('watch-action:leave'), findsNothing);
    expect(says('watch-action:escape', 'Stop watching here'), findsOneWidget);
    expect(enabled(tester, 'escape'), isTrue);
    await action(tester, 'escape');
    final (escape, escapeSeq) = core.sent.last;
    expect(escape.args['action'], {'op': 'escape'});
    expect(escape.args['session'], isNotNull);
    // The command given up completes as disconnected: that is no news.
    core.show(null, seq: seq, error: 'disconnected', available: false);
    core.show(null, seq: escapeSeq, available: false);
    await tester.pump();
    expect(byId('watch'), findsNothing);
    expect(store.watch.problem, isNull);
    expect(store.watch.outstanding, isEmpty);
    expect(store.state.lastError, isNull);
  });

  // A real core: its clock runs, so the playhead is carried by this
  // device's between snapshots; and there is no player here to have
  // loaded anything, so the others are not told that one has.
  testWidgets('with a real core the playhead runs with this device\'s clock '
      'to the end, and nothing is reported ready', (tester) async {
    var now = 1000;
    final (store, core) = await pumpScripted(
      tester,
      simulated: false,
      clock: () => now,
    );
    final view = viewWith({
      'status': 'syncing',
      'controls': ['pause_for_me', 'ready', 'leave', 'request', 'escape'],
    });
    expect(view['target'], isNotNull);
    core.show(view);
    await tester.pump();
    store.watching(const PanelOpened());
    await tester.pump();
    expect(core.watched, isEmpty);
    expect(says('watch-status', 'Syncing'), findsOneWidget);
    expect(
      says('watch-banner', 'No player on this device yet'),
      findsOneWidget,
    );
    expect(byId('watch-action:ready'), findsNothing);
    expect(shownTime(tester), '12:48 / 28:10');
    now += 5000;
    await tester.pump();
    expect(shownTime(tester), '12:53 / 28:10');
    // A snapshot about something else moves nothing.
    core.show({...view, 'revision': 99});
    await tester.pump();
    expect(shownTime(tester), '12:53 / 28:10');
    // The media runs out between snapshots: the picture stops at the
    // end and says so, though the last snapshot said it was playing.
    now += 917000;
    await tester.pump();
    expect(store.state.core.watch!.playing, isTrue);
    expect(shownTime(tester), '28:10 / 28:10');
    expect(find.text('The end'), findsOneWidget);
    expect(core.watched, isEmpty);
    // The same view from the simulator is reported ready at once.
    final (_, simulator) = await pumpScripted(tester);
    simulator.show(view);
    await tester.pump();
    expect(simulator.watched.single.args['action'], {
      'op': 'ready',
      'target': view['target'],
    });
  });

  testWidgets('a room in a state this version does not know says so, and '
      'offers only the ways out', (tester) async {
    final handle = tester.ensureSemantics();
    final (store, core) = await pumpScripted(tester);
    core.show(
      viewWith({
        'status': 'buffering',
        'controls': ['teleport', 'play', 'leave', 'join'],
        'reason': 'weather',
      }),
    );
    await tester.pump();
    expect(tester.takeException(), isNull);
    expect(
      tester.getSemantics(byId('watch-chip')).label,
      contains('Alpine Light · Update Lalia'),
    );
    await press(tester, 'watch-chip');
    expect(says('watch-status', 'Update Lalia'), findsOneWidget);
    expect(says('watch-banner', 'Update Lalia to continue'), findsOneWidget);
    expect(enabled(tester, 'leave'), isTrue);
    for (final op in ['teleport', 'play', 'join']) {
      expect(byId('watch-action:$op'), findsNothing, reason: op);
    }
    // A view the core could not make: only the way out.
    core.show({
      'error': 'clock',
      'session': 's',
      'online': true,
      'pending': false,
      'controls': ['escape'],
    });
    await tester.pump();
    expect(says('watch-status', 'Stopped'), findsOneWidget);
    expect(says('watch-banner', 'lost track of time'), findsOneWidget);
    expect(enabled(tester, 'escape'), isTrue);
    expect(find.byKey(const ValueKey('watch-time')), findsNothing);
    // A refusal with a code nobody knows is still said.
    await action(tester, 'escape');
    core.show(null, seq: core.sent.last.$2, error: 'moonphase');
    await tester.pump();
    store.watching(const PanelOpened());
    await tester.pump();
    expect(
      says('watch-error', 'That did not work (moonphase).'),
      findsOneWidget,
    );
    expect(store.state.lastError, isNull);
    handle.dispose();
  });

  testWidgets('a core that does not watch shows no way in', (tester) async {
    tester.view.devicePixelRatio = 1;
    tester.view.physicalSize = const Size(1280, 800);
    addTearDown(tester.view.reset);
    final core = Scripted();
    final store = Store(core, clientId: 't', clock: () => 0);
    addTearDown(store.dispose);
    core.out.add(
      Snapshot.fromJson(
        ReferenceMachine().handleLine('{"op":"snapshot"}').toJson()
          ..remove('watch')
          ..remove('watch_available')
          ..remove('watch_can_retry'),
      ),
    );
    await tester.pumpWidget(LaliaApp(store: store));
    await tester.pump();
    expect(byId('pane:#general'), findsOneWidget);
    expect(byId('watch-open'), findsNothing);
    expect(byId('watch-open:#general'), findsNothing);
    expect(find.bySemanticsIdentifier(RegExp('^sim:watch')), findsNothing);
  });

  // The person can always type, and can do without a pointer: Tab
  // reaches every control of the room and its ways in, Enter and Space
  // press them, and the arrows move the seek bar.
  testWidgets('the room is found and worked with the keyboard alone', (
    tester,
  ) async {
    final handle = tester.ensureSemantics();
    final store = await pumpApp(tester);
    expect(typingIn(tester), ['#general']);
    await tabTo(tester, 'watch-open:#general');
    await pressKey(tester, LogicalKeyboardKey.enter);
    expect(byId('watch'), findsOneWidget);
    expect(find.text('Choose what to watch together'), findsOneWidget);
    // A title: Space chooses it, and starts nothing.
    await tabTo(tester, 'watch-title:collection%3A7');
    expect(
      tester
          .getSemantics(byId('watch-title:collection%3A7'))
          .getSemanticsData()
          .flagsCollection
          .isFocused,
      Tristate.isTrue,
    );
    await pressKey(tester, LogicalKeyboardKey.space);
    expect(store.watch.chosen, 'collection:7');
    expect(store.state.core.watch, isNull);
    await tabTo(tester, 'watch-action:host');
    await pressKey(tester, LogicalKeyboardKey.enter);
    await tester.pump();
    expect(store.state.core.watch!.title, 'Forest at dusk');
    await simulate(tester, 'watch-join');
    await simulate(tester, 'watch-request');

    // One round of Tab passes every control the room has now, the way
    // back, the surface and the seek bar among them.
    await tabTo(tester, 'watch-action:close');
    final round = await tabTo(tester, 'watch-action:close');
    final offered = {
      for (final id in exposedIds(tester))
        if (id.startsWith('watch-action:')) id,
    };
    expect(offered, containsAll(['watch-action:grant', 'watch-action:play']));
    expect({
      ...round,
      'watch-action:close',
    }, containsAll([...offered, 'watch-surface', 'watch-seek']));
    // In the order they are read: the way back first, then the
    // surface, the bar and the buttons under them.
    final inRoom = [
      for (final id in round)
        if (id.startsWith('watch')) id,
    ];
    expect(
      inRoom.indexOf('watch-surface'),
      lessThan(inRoom.indexOf('watch-seek')),
    );
    expect(
      inRoom.indexOf('watch-seek'),
      lessThan(inRoom.indexOf('watch-action:play')),
    );
    expect(
      inRoom.indexOf('watch-action:play'),
      lessThan(inRoom.indexOf('watch-action:leave')),
    );

    await tabTo(tester, 'watch-action:grant');
    await pressKey(tester, LogicalKeyboardKey.space);
    expect(store.state.core.watch!.controller, 'mira');
    await tabTo(tester, 'watch-action:reclaim');
    await pressKey(tester, LogicalKeyboardKey.enter);
    expect(store.state.core.watch!.canControl, isTrue);
    // The seek bar: each arrow is one seek, sent at once.
    await tabTo(tester, 'watch-seek');
    final before = store.state.nextSeq;
    await tester.sendKeyEvent(LogicalKeyboardKey.arrowRight);
    await tester.pump();
    await tester.pump();
    expect(store.watch.scrub, isNull);
    expect(store.state.core.watch!.positionMs, greaterThan(0));
    // The seek, and the new target reported ready.
    expect(store.state.nextSeq, before + 2);
    final there = store.state.core.watch!.positionMs!;
    await tester.sendKeyEvent(LogicalKeyboardKey.arrowLeft);
    await tester.pump();
    await tester.pump();
    expect(store.state.core.watch!.positionMs, lessThan(there));
    // Back to the chat, and into the room again from the title bar.
    await tabTo(tester, 'watch-action:close');
    await pressKey(tester, LogicalKeyboardKey.enter);
    await tester.pump();
    expect(byId('watch'), findsNothing);
    expect(typingIn(tester), ['#general']);
    await tabTo(tester, 'watch-chip');
    await pressKey(tester, LogicalKeyboardKey.enter);
    expect(byId('watch'), findsOneWidget);
    await pressKey(tester, LogicalKeyboardKey.tab);
    // The sidebar's way in, and an invitation's buttons, likewise.
    await tabTo(tester, 'watch-action:leave');
    await pressKey(tester, LogicalKeyboardKey.enter);
    await tester.pump();
    expect(store.state.core.watch, isNull);
    await alt(tester, LogicalKeyboardKey.digit3);
    expect(store.state.activeChat, '#dev');
    await simulate(tester, 'watch-offer');
    await tabTo(tester, 'watch-action:dismiss');
    await pressKey(tester, LogicalKeyboardKey.space);
    expect(store.state.core.watch!.status, 'dismissed');
    await tabTo(tester, 'watch-open');
    await pressKey(tester, LogicalKeyboardKey.space);
    expect(byId('watch'), findsOneWidget);
    handle.dispose();
  });

  // "The person can always type": nothing the room does, and no click
  // in it, takes the keyboard from the composer.
  testWidgets('typing goes to the composer whatever is clicked in the room '
      'and whatever the room does', (tester) async {
    final store = await pumpApp(tester);
    var typed = '';
    Future<void> type(String why) async {
      await tester.pump();
      expect(typingIn(tester), ['#general'], reason: why);
      // As a keyboard does it: into whatever has the keyboard.
      typed += 'a';
      tester.testTextInput.enterText(typed);
      await tester.pump();
      expect(store.state.conv('#general').draft, typed, reason: why);
    }

    await type('at the start');
    await press(tester, 'watch-open:#general');
    await type('the panel opened');
    await press(tester, 'watch-title:collection%3A42');
    await type('a title chosen');
    await action(tester, 'host');
    await type('hosting');
    await press(tester, 'watch-surface');
    await type('the surface clicked');
    await action(tester, 'play');
    await type('playing');
    await simulate(tester, 'watch-join');
    await simulate(tester, 'watch-request');
    await type('asked for control');
    await action(tester, 'grant');
    await action(tester, 'pause_for_me');
    await type('paused here');
    await simulate(tester, 'watch-drop');
    await type('interrupted');
    await action(tester, 'close');
    await type('the panel closed');
    await press(tester, 'watch-chip');
    await type('back in the room');
    await action(tester, 'retry');
    await action(tester, 'dismiss');
    await type('the room discarded');
    await press(tester, 'watch-open');
    await type('opened from the sidebar');
    expect(typed.length, 13);
  });

  // The person's text may be twice the size: nothing of the room is cut
  // off or laid over something else for it, in a window of any width.
  for (final size in const [Size(320, 640), Size(700, 600), Size(1280, 800)]) {
    testWidgets('at twice the text size the room fits a window '
        '${size.width.round()} wide', (tester) async {
      final handle = tester.ensureSemantics();
      tester.platformDispatcher.textScaleFactorTestValue = 2.0;
      addTearDown(tester.platformDispatcher.clearTextScaleFactorTestValue);
      final store = await pumpApp(tester, size: size);
      Future<void> check(String why) async {
        await tester.pump();
        await tester.pump();
        expect(tester.takeException(), isNull, reason: why);
        final room = tester.getRect(byId('watch'));
        // Every button and line of the room lies within it, whole.
        for (final id in exposedIds(tester)) {
          if (!id.startsWith('watch-') || id == 'watch-chip') continue;
          if (id.startsWith('watch-open') || id.startsWith('watch-invite')) {
            continue;
          }
          final box = tester.getRect(byId(id));
          expect(box.left, greaterThanOrEqualTo(room.left), reason: '$id $why');
          expect(box.right, lessThanOrEqualTo(room.right), reason: '$id $why');
          expect(box.width, greaterThan(0), reason: '$id $why');
        }
        // No button's words are cut short.
        for (final text in tester.widgetList<Text>(
          find.descendant(
            of: find.bySemanticsIdentifier(RegExp('^watch-action:')),
            matching: find.byType(Text),
          ),
        )) {
          expect(text.overflow, isNot(TextOverflow.ellipsis), reason: why);
        }
        for (final paragraph in tester.renderObjectList<RenderParagraph>(
          find.descendant(
            of: find.bySemanticsIdentifier(RegExp('^watch-action:')),
            matching: find.byType(RichText),
          ),
        )) {
          expect(paragraph.didExceedMaxLines, isFalse, reason: why);
          expect(
            paragraph.size.width,
            lessThanOrEqualTo(room.width),
            reason: why,
          );
        }
        expect(byId('compose:${store.state.activeChat}'), findsOneWidget);
        checkReach(tester, 'watch', why);
      }

      store.watching(const PanelOpened('#general'));
      await check('choosing');
      store.watching(TitleChosen(mediaCollection.last.id));
      store.watching(const ActionPressed('host', nowMs: 0));
      store.dispatch(const Inject(Command.watchEvent('watch_join')));
      store.dispatch(const Inject(Command.watchEvent('watch_request')));
      await check('hosting, asked for control');
      store.watching(const ActionPressed('play', nowMs: 0));
      store.watching(const ActionPressed('grant', nowMs: 0));
      store.watching(const ActionPressed('pause_for_me', nowMs: 0));
      expect(store.watch.room!.status, 'paused_here');
      await check('paused here, Mira in control');
      store.dispatch(const Inject(Command.watchEvent('watch_negotiate')));
      await check('interrupted, connecting');
      store.watching(const ActionPressed('abandon', nowMs: 0));
      store.watching(const ActionPressed('retry', nowMs: 0));
      store.dispatch(Inject(Command.watchOffer()));
      await check('Mira wants to host');
      store.watching(const ActionPressed('dismiss', nowMs: 0));
      await tester.pump();
      // A guest's interrupted room, and a refusal with its explanation.
      store.dispatch(Inject(Command.watchOffer('#general')));
      store.watching(const ActionPressed('join', nowMs: 0));
      store.dispatch(const Inject(Command.watchEvent('watch_disconnect')));
      store.watching(const ActionPressed('retry', nowMs: 0));
      store.watching(const ActionPressed('host', nowMs: 0));
      store.watching(TitleChosen(mediaCollection.first.id));
      store.watching(const ActionPressed('host', nowMs: 0));
      expect(store.watch.problem?.code, 'room_active');
      await check('refused');
      // The invitation in the chat, and the chip in the title bar.
      store.watching(const ProblemDismissed());
      store.watching(const ActionPressed('dismiss', nowMs: 0));
      store.dispatch(Inject(Command.watchOffer('#general')));
      store.watching(const PanelClosed());
      await tester.pump();
      await tester.pump();
      expect(tester.takeException(), isNull);
      if (store.state.visible('#general')) {
        expect(byId('watch-invite:#general'), findsOneWidget);
        final invite = tester.getRect(byId('watch-invite:#general'));
        for (final op in ['join', 'dismiss']) {
          final box = tester.getRect(byId('watch-action:$op'));
          expect(invite.contains(box.topLeft), isTrue, reason: op);
          expect(invite.contains(box.bottomRight), isTrue, reason: op);
        }
      }
      handle.dispose();
    });
  }

  for (final size in const [
    Size(320, 640),
    Size(700, 600),
    Size(940, 700),
    Size(1280, 800),
    Size(1600, 1100),
    Size(1500, 500),
  ]) {
    testWidgets('the room fits a window ${size.width.round()} by '
        '${size.height.round()}, beside the chat or above it', (tester) async {
      final handle = tester.ensureSemantics();
      final store = await pumpApp(tester, size: size);
      Future<void> check(String why) async {
        await tester.pump();
        await tester.pump();
        expect(tester.takeException(), isNull, reason: why);
        // The chat stays on screen and can be written in.
        final chat = store.state.activeChat!;
        expect(byId('compose:$chat'), findsOneWidget, reason: why);
        final room = tester.getRect(byId('watch'));
        final chatBox = tester.getRect(pane(chat));
        expect(room.overlaps(chatBox), isFalse, reason: why);
        expect(room.width, greaterThanOrEqualTo(200), reason: why);
        expect(
          size.width > narrowWidth
              ? room.left >= chatBox.right
              : room.bottom <= chatBox.top,
          isTrue,
          reason: why,
        );
        checkReach(tester, 'watch', why);
      }

      store.watching(const PanelOpened('#general'));
      await check('choosing');
      store.watching(TitleChosen(mediaCollection.first.id));
      store.watching(const ActionPressed('host', nowMs: 0));
      store.dispatch(const Inject(Command.watchEvent('watch_join')));
      store.dispatch(const Inject(Command.watchEvent('watch_request')));
      await check('hosting, asked for control');
      store.dispatch(const Inject(Command.watchEvent('watch_disconnect')));
      await check('interrupted');
      // Typing still goes to the chat.
      await tester.enterText(composer('#general'), 'still here');
      await tester.pump();
      expect(store.state.conv('#general').draft, 'still here');
      store.watching(const PanelClosed());
      await tester.pump();
      await tester.pump();
      expect(tester.takeException(), isNull);
      expect(byId('watch'), findsNothing);
      expect(byId('watch-chip'), findsOneWidget);
      handle.dispose();
    });
  }
}
