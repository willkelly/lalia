import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:lalia/core/core.dart';
import 'package:lalia/core/protocol.dart';
import 'package:lalia/ui/app.dart';
import 'package:lalia/ui/model.dart';
import 'package:lalia/ui/store.dart';

import 'scale_test.dart' show checkFit;
import 'support/app.dart';
import 'support/calendar.dart';
import 'support/shared_screens.dart' show scrollToEvent;

class _Peer implements Core {
  final _stream = StreamController<Snapshot>(sync: true);
  final requests = <Map<String, Object?>>[];
  int rev = 0;
  int now = DateTime.utc(2030, 1, 1, 19).millisecondsSinceEpoch;
  late final store = Store(
    this,
    clientId: 'test',
    wallClock: () => now,
    calendarOffset: (_) => const Duration(hours: 5, minutes: 30).inMilliseconds,
  );

  @override
  Stream<Snapshot> get snapshots => _stream.stream;

  @override
  void send(Command command, int seq) => requests.add(command.toJson(seq));

  void pick(CalendarEdge edge, DateTime wall) {
    final view = store.state.dialog;
    if (view is! CalendarDialog) fail('Missing calendar');
    store.dispatch(
      CalendarPicked(view, store.state.agenda!.draft!, edge, wall),
    );
  }

  @override
  Future<void> close() => _stream.close();

  void show(
    List<Map<String, Object?>>? events, {
    int? seq,
    String? error,
    String? storage,
  }) => _stream.add(
    calendar(++rev, events, seq: seq, error: error, storage: storage),
  );

  Map<String, Object?> get action => switch (requests.last['action']) {
    final Map<String, Object?> fields => fields,
    _ => throw StateError('Expected an action in ${requests.last}'),
  };
}

Future<_Peer> _pump(
  WidgetTester tester,
  List<Map<String, Object?>>? events, {
  bool use24Hour = true,
}) async {
  final peer = _Peer();
  await tester.pumpWidget(
    Builder(
      builder: (context) => MediaQuery(
        data: MediaQuery.of(context).copyWith(alwaysUse24HourFormat: use24Hour),
        child: LaliaApp(store: peer.store),
      ),
    ),
  );
  addTearDown(peer.close);
  addTearDown(peer.store.dispose);
  peer.show(events, seq: 1);
  await tester.pumpAndSettle();
  return peer;
}

Future<void> _tap(WidgetTester tester, String label) async {
  final button = find.text(label);
  // Let the field finish bringing its caret into view before scrolling
  // the other way to a button.
  await tester.pumpAndSettle();
  await tester.ensureVisible(button);
  await tester.pumpAndSettle();
  expect(button.hitTestable(), findsOneWidget);
  await tester.tap(button);
  await tester.pumpAndSettle();
}

Future<void> _open(WidgetTester tester, [String chat = '#dev']) async {
  final calendar = await headerAction(tester, chat, 'calendar');
  await tester.ensureVisible(calendar);
  await tester.pumpAndSettle();
  await tester.tap(calendar);
  await tester.pumpAndSettle();
}

Finder _field(String label) => find.byWidgetPredicate(
  (w) => w is TextField && w.decoration?.labelText == label,
);

void _largeType(WidgetTester tester) {
  tester.platformDispatcher.textScaleFactorTestValue = 3;
  tester.view.devicePixelRatio = 1;
  tester.view.physicalSize = const Size(320, 520);
  addTearDown(tester.view.reset);
  addTearDown(tester.platformDispatcher.clearTextScaleFactorTestValue);
}

void main() {
  testWidgets('reminders cover 48 hours, and dismiss only the shown revision', (
    tester,
  ) async {
    final peer = await _pump(tester, []);
    final start = peer.now + 2 * Duration.millisecondsPerDay;
    final row = {...invitation, 'start_ms': start, 'end_ms': start + 3600000};
    final banner = byId('next-event:#dev');
    peer.show([
      {...row, 'start_ms': start + 1},
    ]);
    await tester.pumpAndSettle();
    expect(banner, findsNothing);
    peer.show([row]);
    await tester.pumpAndSettle();
    await tester.tap(find.byTooltip('Dismiss event reminder'));
    peer.show([
      {...row, 'rsvp': 'going'},
    ]);
    await tester.pumpAndSettle();
    expect(banner, findsNothing);
    expect(peer.store.state.dialog, isNull);
    peer.show([
      {...row, 'revision': 2},
    ]);
    await tester.pumpAndSettle();
    expect(banner, findsOneWidget);
    expect(peer.requests, hasLength(1));
  });

  testWidgets(
    'local pickers move a new event and default its end to one hour later',
    (tester) async {
      final peer = await _pump(tester, []);
      await _open(tester);
      await _tap(tester, 'New event');
      await tester.enterText(_field('Title'), 'Brunch');
      await tester.tap(find.byTooltip('Choose start date'));
      await tester.pumpAndSettle();
      await tester.tap(find.text('5'));
      await _tap(tester, 'OK');
      expect(find.text('Sat, 5 Jan'), findsNWidgets(2));
      await tester.tap(find.byTooltip('Choose start time'));
      await tester.pumpAndSettle();
      expect(find.byType(TimePickerDialog), findsOneWidget);
      await tester.tap(find.byTooltip('Switch to text input mode'));
      await tester.pumpAndSettle();
      final inputs = find.descendant(
        of: find.byType(TimePickerDialog),
        matching: find.byType(TextField),
      );
      await tester.enterText(inputs.first, '10');
      await tester.enterText(inputs.last, '15');
      await _tap(tester, 'OK');
      expect(find.text('11:15'), findsOneWidget);
      await _tap(tester, 'Save');
      expect(
        peer.action['start_ms'],
        DateTime.utc(2030, 1, 5, 4, 45).millisecondsSinceEpoch,
      );
      expect(
        peer.action['end_ms'],
        DateTime.utc(2030, 1, 5, 5, 45).millisecondsSinceEpoch,
      );
    },
  );

  testWidgets(
    'the chat card opens the next live event without replying or changing the draft',
    (tester) async {
      final start = DateTime.utc(2030, 1, 2, 20).millisecondsSinceEpoch;
      final upcoming = {
        ...invitation,
        'start_ms': start,
        'end_ms': start + Duration.millisecondsPerHour,
      };
      final peer = await _pump(tester, [
        event,
        {
          ...upcoming,
          'id': 'old',
          'title': 'Cancelled event',
          'cancelled': true,
        },
        upcoming,
      ]);
      await tester.enterText(composer('#dev'), 'unsent');
      final card = byId('next-event:#dev');
      expect(
        find.descendant(of: card, matching: find.text('Dinner')),
        findsOneWidget,
      );
      expect(find.text('Tomorrow, 3 Jan · 01:30 – 02:30'), findsOneWidget);
      await tester.tap(card);
      await tester.pumpAndSettle();
      expect(find.text('Going').hitTestable(), findsOneWidget);
      expect(peer.requests, hasLength(1));
      await tester.sendKeyEvent(LogicalKeyboardKey.escape);
      await tester.pumpAndSettle();
      expect(peer.store.state.conv('#dev').draft, 'unsent');
      peer.show([
        event,
        {...upcoming, 'revision': 2, 'cancelled': true},
      ]);
      await tester.pumpAndSettle();
      expect(card, findsNothing);
    },
  );

  testWidgets('midnight at the end of a day does not add another day', (
    tester,
  ) async {
    final peer = await _pump(tester, []);
    await _open(tester);
    await _tap(tester, 'New event');
    await tester.enterText(_field('Title'), 'Christmas');
    peer.pick(CalendarEdge.start, DateTime.utc(2030, 12, 25));
    peer.pick(CalendarEdge.end, DateTime.utc(2030, 12, 26));
    await _tap(tester, 'All day');
    await _tap(tester, 'All day');
    expect(find.text('Thu, 26 Dec'), findsOneWidget);
    await _tap(tester, 'All day');
    await _tap(tester, 'Save');
    expect(
      peer.action['end_ms'],
      DateTime.utc(2030, 12, 26).millisecondsSinceEpoch,
    );
  });

  testWidgets('editing the last day keeps it across midnight toggles', (
    tester,
  ) async {
    final peer = await _pump(tester, []);
    await _open(tester);
    await _tap(tester, 'New event');
    peer.pick(CalendarEdge.start, DateTime.utc(2030, 12, 25));
    peer.pick(CalendarEdge.end, DateTime.utc(2030, 12, 28));
    await _tap(tester, 'All day');
    expect(find.text('Fri, 27 Dec'), findsOneWidget);
    peer.pick(CalendarEdge.end, DateTime.utc(2030, 12, 31));
    await _tap(tester, 'All day');
    expect(find.text('Wed, 1 Jan 2031'), findsOneWidget);
    await _tap(tester, 'All day');
    expect(find.text('Tue, 31 Dec'), findsOneWidget);
  });

  testWidgets('a single all-day date survives saving and a title edit', (
    tester,
  ) async {
    final peer = await _pump(tester, []);
    await _open(tester);
    await _tap(tester, 'New event');
    await tester.enterText(_field('Title'), 'Holiday');
    await _tap(tester, 'All day');
    peer.pick(CalendarEdge.start, DateTime.utc(2032, 2, 29));
    await _tap(tester, 'Save');
    final start = DateTime.utc(2032, 2, 29).millisecondsSinceEpoch;
    final end = DateTime.utc(2032, 3, 1).millisecondsSinceEpoch;
    expect(peer.action, {
      'op': 'create',
      'chat': '#dev',
      'id': isNotEmpty,
      'title': 'Holiday',
      'all_day': true,
      'start_ms': start,
      'end_ms': end,
    });
    final saved = {
      ...event,
      'id': peer.action['id'],
      'title': 'Holiday',
      'description': null,
      'all_day': true,
      'start_date_ms': start,
      'end_date_ms': end,
    }..removeWhere((key, _) => key == 'start_ms' || key == 'end_ms');
    peer.show([saved], seq: 2);
    await tester.pumpAndSettle();
    expect(find.text('Sun, 29 Feb 2032 · All day'), findsOneWidget);
    await _tap(tester, 'Edit');
    await tester.enterText(_field('Title'), 'Leap day');
    await _tap(tester, 'Save');
    expect(peer.action, {
      'op': 'edit',
      'chat': '#dev',
      'id': saved['id'],
      'revision': 1,
      'title': 'Leap day',
      'all_day': true,
      'start_ms': start,
      'end_ms': end,
    });
  });

  testWidgets('the last day is inclusive even across a month boundary', (
    tester,
  ) async {
    final peer = await _pump(tester, []);
    await _open(tester);
    await _tap(tester, 'New event');
    await _tap(tester, 'All day');
    await tester.enterText(_field('Title'), 'Retreat');
    peer.pick(CalendarEdge.start, DateTime.utc(2030, 3, 31));
    peer.pick(CalendarEdge.end, DateTime.utc(2030, 3, 30));
    await _tap(tester, 'Save');
    expect(find.textContaining('cannot be before'), findsOneWidget);
    peer.pick(CalendarEdge.end, DateTime.utc(2030, 4, 1));
    await _tap(tester, 'Save');
    expect(
      peer.action['end_ms'],
      DateTime.utc(2030, 4, 2).millisecondsSinceEpoch,
    );
  });

  for (final use24Hour in [true, false]) {
    testWidgets('device clock (24-hour: $use24Hour) in agenda and editor', (
      tester,
    ) async {
      final start = DateTime.utc(2030, 1, 1, 18, 30).millisecondsSinceEpoch;
      await _pump(tester, [
        {...event, 'start_ms': start, 'end_ms': start + 12 * 3600000},
      ], use24Hour: use24Hour);
      await _open(tester);
      expect(
        find.text(
          use24Hour
              ? 'Today, 2 Jan · 00:00 – 12:00'
              : 'Today, 2 Jan · 12:00 AM – 12:00 PM',
        ),
        findsOneWidget,
      );
      await _tap(tester, 'Planning');
      expect(
        find.textContaining(
          use24Hour ? '00:00 UTC+05:30' : '12:00 AM UTC+05:30',
        ),
        findsOneWidget,
      );
      expect(
        find.textContaining(
          use24Hour ? '12:00 UTC+05:30' : '12:00 PM UTC+05:30',
        ),
        findsOneWidget,
      );
      await _tap(tester, 'Edit');
      expect(find.text(use24Hour ? '00:00' : '12:00 AM'), findsOneWidget);
      expect(find.byType(CalendarDatePicker), findsNothing);
      expect(find.byTooltip('Choose start date'), findsOneWidget);
    });
  }

  testWidgets('the agenda follows local midnight and the exclusive end', (
    tester,
  ) async {
    final midnight = DateTime.utc(2030, 1, 1, 18, 30).millisecondsSinceEpoch;
    const hour = Duration.millisecondsPerHour;
    final peer = await _pump(tester, [
      for (var i = -1; i <= 1; i++)
        {
          ...event,
          'id': '$i',
          'title': 'Meeting $i',
          'start_ms': midnight + i * hour,
          'end_ms': midnight + (i + 1) * hour,
        },
      {
        ...event,
        'id': 'off',
        'cancelled': true,
        'start_ms': midnight + 2 * hour,
        'end_ms': midnight + 3 * hour,
      },
    ]);
    await _open(tester);
    expect(find.text('Meeting -1').hitTestable(), findsNothing);
    expect(find.text('Meeting 0').hitTestable(), findsOneWidget);
    expect(find.text('In progress'), findsOneWidget);
    expect(find.text('Today, 2 Jan · 01:00 – 02:00'), findsOneWidget);
    expect(find.text('Today, 2 Jan · 00:00 – 01:00'), findsOneWidget);
    peer.now = midnight + hour;
    peer.store.dispatch(const WindowFocusChanged(true));
    await tester.pumpAndSettle();
    expect(find.text('Past'), findsOneWidget);
    expect(find.text('In progress'), findsOneWidget);
    await scrollToEvent(tester, find.text('Cancelled'));
    expect(find.text('Cancelled'), findsOneWidget);
    await scrollToEvent(tester, find.text('Meeting -1'), back: true);
    await tester.ensureVisible(find.text('Meeting -1'));
    await tester.pumpAndSettle();
    expect(find.text('Meeting -1').hitTestable(), findsOneWidget);
    expect(peer.requests, hasLength(1));
  });

  testWidgets(
    'one list reaches a later invitation by keyboard and replies once',
    (tester) async {
      final peer = await _pump(tester, [
        for (var i = 0; i < 10; i++)
          {...event, 'id': '$i', 'title': 'Meeting $i', 'controls': []},
        invitation,
      ]);
      await _open(tester);
      expect(find.text('Meeting 0'), findsOneWidget);
      expect(find.byType(TextFormField), findsNothing);
      expect(find.text('Upcoming'), findsNothing);
      expect(find.text('Next'), findsNothing);
      for (var i = 0; i < 12; i++) {
        await tester.sendKeyEvent(LogicalKeyboardKey.tab);
        await tester.pumpAndSettle();
      }
      expect(Focus.of(tester.element(find.text('Going'))).hasFocus, isTrue);
      await tester.sendKeyEvent(LogicalKeyboardKey.enter);
      await tester.pumpAndSettle();
      expect(peer.action['response'], 'going');
      expect(find.text('Saving reply…'), findsOneWidget);
      peer.show([
        for (var i = 0; i < 10; i++)
          {...event, 'id': '$i', 'title': 'Meeting $i', 'controls': []},
        {...invitation, 'rsvp': 'going'},
      ], seq: 2);
      await tester.pumpAndSettle();
      expect(peer.requests.map((r) => r['op']), ['snapshot', 'calendar']);
      expect(find.widgetWithText(FilledButton, 'Going'), findsOneWidget);
      await _tap(tester, 'Going');
      expect(peer.requests, hasLength(2));
    },
  );

  testWidgets('a refused reply leaves the invitation and list usable', (
    tester,
  ) async {
    final peer = await _pump(tester, [invitation]);
    await _open(tester);
    await _tap(tester, 'Going');
    expect(peer.action['response'], 'going');
    peer.show([invitation], seq: 2, error: 'storage');
    await tester.pumpAndSettle();
    expect(find.textContaining('Check disk space'), findsOneWidget);
    await _tap(tester, 'Dinner');
    expect(find.text('New event'), findsOneWidget);
    expect(peer.requests, hasLength(2));
    await _tap(tester, 'Decline');
    expect(peer.action['response'], 'declined');
  });

  testWidgets(
    'an unknown answer retires a pending cancellation, not the event permissions',
    (tester) async {
      final unanswered = {...event}..remove('rsvp');
      final peer = await _pump(tester, [unanswered]);
      await _open(tester);
      expect(find.text('Guest: No reply yet'), findsOneWidget);
      await _tap(tester, 'Cancel event');
      final cancel = tester
          .widget<FilledButton>(
            find.widgetWithText(FilledButton, 'Confirm cancellation'),
          )
          .onPressed!;
      peer.show([
        {...unanswered, 'rsvp_unsupported': true},
      ]);
      cancel();
      await tester.pumpAndSettle();
      expect(peer.requests, hasLength(1));
      expect(find.text('Confirm cancellation'), findsNothing);
      expect(find.textContaining('Unknown reply'), findsOneWidget);
      expect(find.textContaining('Update needed'), findsOneWidget);
      expect(find.textContaining('No reply yet'), findsNothing);
      expect(find.textContaining('15 Jan 2027'), findsOneWidget);
      expect(find.text('Edit'), findsOneWidget);
      await _tap(tester, 'Cancel event');
      await _tap(tester, 'Confirm cancellation');
      expect(peer.action['op'], 'cancel');
    },
  );

  testWidgets(
    'a waiting reply is local; a changed schedule needs a fresh answer',
    (tester) async {
      final peer = await _pump(tester, [
        {...invitation, 'rsvp': 'going', 'rsvp_waiting': true},
      ]);
      await _open(tester);
      expect(find.widgetWithText(FilledButton, 'Going'), findsOneWidget);
      expect(find.textContaining('Waiting for the organizer'), findsOneWidget);
      expect(find.textContaining('delivered'), findsNothing);
      expect(find.widgetWithText(OutlinedButton, 'Going'), findsNothing);
      peer.show([
        {...invitation, 'revision': 2, 'rsvp_reset': true},
      ]);
      await tester.pumpAndSettle();
      expect(peer.requests, hasLength(1));
      expect(find.textContaining('Waiting for the organizer'), findsNothing);
      expect(find.widgetWithText(FilledButton, 'Going'), findsNothing);
      expect(
        find.textContaining('Your previous reply no longer counts'),
        findsOneWidget,
      );
      expect(find.textContaining('reply again'), findsOneWidget);
      await _tap(tester, 'Going');
      expect(peer.action['revision'], 2);
      expect(peer.action['response'], 'going');
      peer.show([
        {...invitation, 'revision': 2, 'rsvp': 'going'},
      ], seq: 2);
      await tester.pumpAndSettle();
      expect(find.widgetWithText(FilledButton, 'Going'), findsOneWidget);
      expect(find.textContaining('no longer counts'), findsNothing);
    },
  );

  testWidgets(
    'a guest sees who invited them and cannot overwrite an unknown reply',
    (tester) async {
      final peer = await _pump(tester, []);
      final snapshot = calendar(++peer.rev, [
        {...invitation, 'rsvp_unsupported': true, 'rsvp_waiting': true},
      ]);
      peer._stream.add(
        Snapshot.fromJson({
          ...snapshot.toJson(),
          'chats': [
            for (final chat in snapshot.chats) chat.toJson(),
            {'id': '@mira', 'name': '@Mira', 'kind': 'dm'},
          ],
        }),
      );
      await tester.pumpAndSettle();
      await _open(tester);
      expect(find.text('Invited by Mira'), findsOneWidget);
      expect(find.textContaining('your saved answer'), findsOneWidget);
      expect(find.textContaining('Waiting for the organizer'), findsOneWidget);
      expect(find.text('Going'), findsNothing);
      expect(find.textContaining('No reply yet'), findsNothing);
      expect(find.textContaining('15 Jan 2027'), findsOneWidget);
    },
  );

  testWidgets('a stale handoff points to the latest event, not another retry', (
    tester,
  ) async {
    final peer = await _pump(tester, [
      {
        ...invitation,
        'rsvp': 'going',
        'handoff_errors': {
          'rsvp': {'reason': 'stale_revision', 'revision': 1, 'serial': 4},
        },
      },
    ]);
    await _open(tester);
    expect(find.textContaining('The event changed'), findsOneWidget);
    expect(find.text('You: Going'), findsNothing);
    expect(find.textContaining('Reconnect to retry'), findsNothing);
    expect(find.text('Maybe'), findsNothing);
    peer.show([
      {...invitation, 'revision': 2},
    ]);
    await tester.pumpAndSettle();
    await _tap(tester, 'Maybe');
    expect(peer.action['revision'], 2);
  });

  testWidgets(
    'an unsupported replacement retires controls before the next frame',
    (tester) async {
      final peer = await _pump(tester, [invitation]);
      await _open(tester);
      final going = tester
          .widget<OutlinedButton>(find.widgetWithText(OutlinedButton, 'Going'))
          .onPressed!;
      final unsupported = {
        ...invitation,
        'revision': 2,
        'unsupported': true,
        'rsvp_reset': true,
      }..removeWhere((key, _) => key == 'start_ms' || key == 'end_ms');
      peer.show([
        unsupported,
        {...event, 'unsupported': true, 'cancelled': true},
      ]);
      going();
      await tester.pumpAndSettle();
      expect(peer.requests, hasLength(1));
      expect(find.text('Dinner'), findsOneWidget);
      expect(find.text('Planning'), findsOneWidget);
      expect(find.text('Cancelled'), findsOneWidget);
      expect(find.text('Update needed'), findsNWidgets(2));
      expect(find.text('Organized by you'), findsOneWidget);
      expect(find.text('Invited by b'), findsOneWidget);
      expect(
        find.textContaining('Some events could not be read'),
        findsNothing,
      );
      expect(find.textContaining('Start:'), findsNothing);
      expect(find.text('Going'), findsNothing);
      expect(
        find.textContaining('previous reply no longer counts'),
        findsOneWidget,
      );
      expect(find.text('Maybe'), findsNothing);
      expect(find.text('Decline'), findsNothing);
      expect(find.text('Edit'), findsNothing);
      expect(find.text('New event'), findsOneWidget);
    },
  );

  testWidgets(
    'a bad invitation leaves bounded previews and organizer actions available',
    (tester) async {
      final description = '${'\n' * 8188}tail';
      final long = {...event, 'title': 'x' * 512, 'description': description};
      final peer = await _pump(tester, [
        long,
        {...invitation, 'rsvp': 3},
      ]);
      await _open(tester);
      expect(
        find.textContaining('Some events could not be read'),
        findsOneWidget,
      );
      expect(find.text('Going'), findsNothing);
      expect(find.text('New event'), findsOneWidget);
      expect(tester.getSize(find.text(description)).height, lessThan(100));
      expect(tester.getSize(find.text('x' * 512)).height, lessThan(100));
      await _tap(tester, 'x' * 512);
      expect(find.widgetWithText(SelectableText, description), findsOneWidget);
      await tester.tap(find.byTooltip('Show less'));
      await tester.pumpAndSettle();
      await _tap(tester, 'Edit');
      await tester.enterText(_field('Title'), 'Updated');
      await _tap(tester, 'Save');
      expect(peer.action['op'], 'edit');
      expect(peer.action['title'], 'Updated');
    },
  );

  testWidgets('changing pairs takes the draft with it', (tester) async {
    final peer = await _pump(tester, []);
    await _open(tester);
    await _tap(tester, 'New event');
    await tester.enterText(_field('Title'), 'Private plans');
    await tester.pumpAndSettle();
    peer._stream.add(calendar(++peer.rev, [], remote: 'other'));
    await tester.pumpAndSettle();
    expect(_field('Title'), findsNothing);
    expect(peer.store.state.agenda, isNull);
    await _open(tester);
    expect(find.textContaining('Resume draft'), findsNothing);
    await _tap(tester, 'New event');
    expect(find.text('Private plans'), findsNothing);
    expect(peer.requests, hasLength(1));
  });

  testWidgets('Escape, switching chats and Close keep each unfinished event', (
    tester,
  ) async {
    final peer = await _pump(tester, [event]);
    await _open(tester);
    await _tap(tester, 'New event');
    await tester.enterText(_field('Title'), 'Breakfast');
    peer.pick(CalendarEdge.start, DateTime.utc(2030, 2, 28, 9, 30));
    peer.pick(CalendarEdge.end, DateTime.utc(2030, 2, 28, 8, 30));
    await tester.enterText(_field('Description'), 'first\nsecond');
    await _tap(tester, 'All day');
    await tester.sendKeyEvent(LogicalKeyboardKey.escape);
    await tester.pumpAndSettle();
    expect(peer.store.state.dialog, isNull);
    peer.store.dispatch(const SelectChat('#work'));
    await tester.pumpAndSettle();
    await _open(tester, '#work');
    expect(find.textContaining('Breakfast'), findsNothing);
    await _tap(tester, 'New event');
    await tester.enterText(_field('Title'), 'All hands');
    peer.store.dispatch(const SelectChat('#dev'));
    await tester.pumpAndSettle();
    await _open(tester);
    expect(find.textContaining('Resume draft'), findsNothing);
    await _tap(tester, 'New event');
    expect(find.text('Breakfast'), findsOneWidget);
    expect(find.text('Last day'), findsOneWidget);
    await _tap(tester, 'All day');
    expect(find.text('09:30'), findsOneWidget);
    expect(find.text('08:30'), findsOneWidget);
    expect(find.text('first\nsecond'), findsOneWidget);
    await tester.tap(find.byTooltip('Close'));
    await tester.pumpAndSettle();
    await _open(tester);
    await _tap(tester, 'New event');
    expect(find.text('08:30'), findsOneWidget);
    await _tap(tester, 'Discard draft');
    await _tap(tester, 'New event');
    expect(find.text('Breakfast'), findsNothing);
    peer.store.dispatch(const SelectChat('#work'));
    await tester.pumpAndSettle();
    await _open(tester, '#work');
    await _tap(tester, 'New event');
    expect(find.text('All hands'), findsOneWidget);
    expect(peer.requests, hasLength(1));
  });

  testWidgets('safe mode allows drafts and explains why saving is paused', (
    tester,
  ) async {
    _largeType(tester);
    final peer = await _pump(tester, [event, invitation]);
    final safe = calendar(++peer.rev, [event, invitation]);
    void disabled(String label) => expect(
      tester
          .widget<ButtonStyleButton>(
            find.ancestor(
              of: find.text(label),
              matching: find.bySubtype<ButtonStyleButton>(),
            ),
          )
          .onPressed,
      isNull,
    );
    peer._stream.add(
      Snapshot.fromJson({
        ...safe.toJson(),
        'safe_mode': 'text_only',
        'chats': [for (final c in safe.chats) c.toJson(), safeChannel.toJson()],
      }),
    );
    peer.store.dispatch(SelectChat(safeChannel.id));
    peer.store.dispatch(
      ShowCalendar(safeChannel.id, time: peer.store.calendarTime),
    );
    expect(peer.store.state.activeChat, safeChannel.id);
    expect(peer.store.state.dialog, isNull);
    peer.store.dispatch(const SelectChat('#dev'));
    await tester.pumpAndSettle();
    await _open(tester);
    expect(find.textContaining('You can draft events'), findsOneWidget);
    checkFit(tester, 'safe mode notice');
    await _tap(tester, 'New event');
    await tester.enterText(_field('Title'), 'Tomorrow');
    disabled('Save');
    checkFit(tester, 'safe mode draft');
    await _tap(tester, 'Discard draft');
    for (final label in ['Cancel event', 'Going', 'Maybe', 'Decline']) {
      await scrollToEvent(tester, find.text(label));
      disabled(label);
    }
    await scrollToEvent(tester, find.text('Edit'), back: true);
    await _tap(tester, 'Edit');
    await tester.enterText(_field('Title'), 'Changed');
    await tester.pumpAndSettle();
    expect(find.text('Changed'), findsOneWidget);
    disabled('Save');
    await tester.enterText(_field('Description'), 'Add this too');
    peer.show([event, invitation]);
    await tester.pumpAndSettle();
    expect(peer.requests, hasLength(1));
    await _tap(tester, 'Save');
    expect(peer.action['title'], 'Changed');
    expect(peer.action['description'], 'Add this too');
  });

  testWidgets(
    'only the active supported chat opens; Escape restores its draft',
    (tester) async {
      final peer = await _pump(tester, null);
      expect(find.byTooltip('Calendar'), findsNothing);
      peer.store.dispatch(ShowCalendar('#dev', time: peer.store.calendarTime));
      expect(peer.store.state.dialog, isNull);
      peer.show([]);
      peer.store.dispatch(ShowCalendar('#work', time: peer.store.calendarTime));
      expect(peer.store.state.dialog, isNull);
      await tester.pump();
      await tester.enterText(composer('#dev'), 'unsent');
      await _open(tester);
      expect(find.text('No events in this chat yet.'), findsOneWidget);
      expect(exposedIds(tester), isNot(contains('pane:#dev')));
      await tester.sendKeyEvent(LogicalKeyboardKey.enter);
      await tester.pumpAndSettle();
      expect(_field('Title'), findsOneWidget);
      await tester.enterText(_field('Title'), 'not a message');
      await tester.sendKeyEvent(LogicalKeyboardKey.tab);
      await tester.pumpAndSettle();
      await tester.sendKeyEvent(LogicalKeyboardKey.space);
      await tester.pumpAndSettle();
      expect(find.text('Last day'), findsOneWidget);
      await tester.sendKeyEvent(LogicalKeyboardKey.tab);
      await tester.pumpAndSettle();
      await tester.sendKeyEvent(LogicalKeyboardKey.enter);
      await tester.pumpAndSettle();
      expect(find.byType(CalendarDatePicker), findsOneWidget);
      await tester.sendKeyEvent(LogicalKeyboardKey.escape);
      await tester.pumpAndSettle();
      expect(_field('Title'), findsOneWidget);
      await tester.sendKeyEvent(LogicalKeyboardKey.escape);
      await tester.pumpAndSettle();
      expect(peer.store.state.dialog, isNull);
      expect(peer.store.state.conv('#dev').draft, 'unsent');
      expect(peer.requests, hasLength(1));
      peer.show(null, storage: 'storage');
      await tester.pump();
      await _open(tester);
      expect(find.textContaining('Check disk space'), findsOneWidget);
      expect(find.text('New event'), findsNothing);
    },
  );

  testWidgets(
    'Save validates, preserves typed fields on refusal and creates once',
    (tester) async {
      final peer = await _pump(tester, []);
      await _open(tester);
      Future<void> draft() async {
        await _tap(tester, 'New event');
        await tester.enterText(_field('Title'), 'Breakfast');
        peer.pick(CalendarEdge.start, DateTime.utc(2030, 2, 28, 9, 30));
        peer.pick(CalendarEdge.end, DateTime.utc(2030, 2, 28, 9, 30));
        await tester.enterText(_field('Description'), 'a\nb');
        await _tap(tester, 'Save');
        expect(find.text('End must be after start.'), findsOneWidget);
        peer.pick(CalendarEdge.end, DateTime.utc(2030, 2, 28, 10, 15));
        await _tap(tester, 'Save');
      }

      await draft();
      final first = peer.action;
      expect(first, {
        'op': 'create',
        'chat': '#dev',
        'id': isNotEmpty,
        'title': 'Breakfast',
        'description': 'a\nb',
        'start_ms': DateTime.utc(2030, 2, 28, 4).millisecondsSinceEpoch,
        'end_ms': DateTime.utc(2030, 2, 28, 4, 45).millisecondsSinceEpoch,
      });
      expect(find.text('Save'), findsNothing);
      peer.show([], seq: 2, error: 'storage');
      await tester.pumpAndSettle();
      expect(find.textContaining('Check disk space'), findsOneWidget);
      expect(find.text('09:30'), findsOneWidget);
      expect(find.text('a\nb'), findsOneWidget);
      await _tap(tester, 'Save');
      expect(peer.action, first);
      final saved = {...event, ...first, 'rsvp': null}..remove('op');
      peer.show([saved], seq: 3);
      await tester.pumpAndSettle();
      expect(find.text('Event saved here.'), findsOneWidget);
      await draft();
      expect(peer.action['id'], isNot(first['id']));
      peer.show([saved], seq: 4, error: 'calendar_full');
      await tester.pumpAndSettle();
      expect(
        find.textContaining('Cancelling does not free space'),
        findsOneWidget,
      );
      await _tap(tester, 'Discard draft');
      expect(_field('Title'), findsNothing);
      expect(find.text('New event'), findsOneWidget);
    },
  );

  testWidgets(
    'a saved creation survives leaving the dialog and a lost answer without a duplicate',
    (tester) async {
      final peer = await _pump(tester, []);
      await _open(tester);
      await _tap(tester, 'New event');
      await tester.enterText(_field('Title'), 'Lunch');
      await _tap(tester, 'Save');
      final saved = {...event, 'description': null, ...peer.action}
        ..remove('op');
      await tester.sendKeyEvent(LogicalKeyboardKey.escape);
      await tester.pumpAndSettle();
      peer.show([saved]);
      await _open(tester);
      expect(peer.requests.last, {'op': 'snapshot', 'seq': 3});
      expect(find.text('Refreshing calendar…'), findsOneWidget);
      peer.show(
        [
          {...saved, 'handoff_errors': []},
        ],
        seq: 3,
        error: 'storage',
      );
      await tester.pumpAndSettle();
      expect(find.textContaining('Could not confirm'), findsOneWidget);
      await _tap(tester, 'New event');
      expect(find.text('Lunch'), findsOneWidget);
      expect(find.text('Save'), findsNothing);
      await _tap(tester, 'Discard draft');
      await _tap(tester, 'New event');
      await tester.enterText(_field('Title'), 'Lunch');
      await _tap(tester, 'Save');
      expect(find.textContaining('awaiting confirmation'), findsOneWidget);
      await tester.enterText(_field('Title'), 'Another meeting');
      peer.show([saved]);
      await tester.pumpAndSettle();
      expect(find.text('Another meeting'), findsOneWidget);
      await _tap(tester, 'Discard draft');
      expect(find.text('Guest: Going'), findsOneWidget);
      expect(peer.requests.map((j) => j['op']), [
        'snapshot',
        'calendar',
        'snapshot',
      ]);
    },
  );

  testWidgets(
    'a partial answer confirms a readable RSVP and releases the agenda',
    (tester) async {
      final bad = {...event, 'chat': '#work', 'revision': 'new'};
      final peer = await _pump(tester, [bad, invitation]);
      await _open(tester);
      await _tap(tester, 'Going');
      peer.show([
        bad,
        {...invitation, 'rsvp': 'going'},
      ], seq: 2);
      await tester.pumpAndSettle();
      expect(find.text('Your reply was saved here.'), findsOneWidget);
      expect(find.widgetWithText(FilledButton, 'Going'), findsOneWidget);
      expect(
        find.textContaining('Some events could not be read'),
        findsOneWidget,
      );
      await _tap(tester, 'New event');
      await tester.enterText(_field('Title'), 'Next meeting');
      await _tap(tester, 'Save');
      final original = peer.action;
      expect(original['op'], 'create');
      final unreadable = {...event, ...original, 'title': []};
      peer.show([bad, unreadable, invitation], seq: 3);
      await tester.pumpAndSettle();
      expect(find.textContaining('Could not confirm'), findsOneWidget);
      expect(find.text('Save'), findsNothing);
      expect(find.text('Next meeting'), findsOneWidget);
      await _tap(tester, 'Discard draft');
      expect(peer.requests, hasLength(3));
      peer.show([
        bad,
        {...event, ...original, 'description': null},
        invitation,
      ]);
      await tester.pumpAndSettle();
      await _tap(tester, 'Maybe');
      expect(peer.action['response'], 'maybe');
      peer.show(
        [
          bad,
          {...invitation, 'rsvp': 'maybe'},
        ],
        seq: 4,
        error: 'stale_revision',
      );
      await tester.pumpAndSettle();
      expect(find.textContaining('This event changed'), findsOneWidget);
      expect(find.text('Your reply was saved here.'), findsNothing);
    },
  );

  testWidgets(
    'cancellation observes a late RSVP before the next frame; edit clears description',
    (tester) async {
      final peer = await _pump(tester, [event]);
      await _open(tester);
      await _tap(tester, 'Cancel event');
      expect(find.textContaining('Cancellation is final'), findsOneWidget);
      expect(peer.requests, hasLength(1));
      final callback = tester
          .widget<FilledButton>(
            find.widgetWithText(FilledButton, 'Confirm cancellation'),
          )
          .onPressed!;
      final latest = {...event, 'rsvp': 'maybe'};
      peer.show([latest]);
      callback();
      expect(peer.requests, hasLength(1));
      await tester.pumpAndSettle();
      expect(find.text('Confirm cancellation'), findsNothing);
      expect(find.text('Guest: Maybe'), findsOneWidget);
      await _tap(tester, 'Edit');
      await tester.enterText(_field('Description'), '');
      expect(find.textContaining('clears the guest'), findsOneWidget);
      expect(peer.requests, hasLength(1));
      await _tap(tester, 'Save');
      expect(peer.action, {
        'op': 'edit',
        'chat': '#dev',
        'id': 'meet:α',
        'revision': 1,
        'title': 'Planning',
        'start_ms': 1800000000001,
        'end_ms': 1800001800002,
      });
      peer.show([
        {...latest, 'description': null, 'revision': 2, 'rsvp': null},
      ], seq: 2);
      await tester.pumpAndSettle();
      await _tap(tester, 'Cancel event');
      await _tap(tester, 'Confirm cancellation');
      expect(peer.action, {
        'op': 'cancel',
        'chat': '#dev',
        'id': 'meet:α',
        'revision': 2,
      });
      final cancelled = {
        ...latest,
        'cancelled': true,
        'revision': 3,
        'rsvp': null,
        'controls': [],
      };
      peer.show([cancelled], seq: 3);
      peer.show([
        {
          ...cancelled,
          'handoff_errors': {
            'event': {'revision': 3, 'reason': 'unsupported'},
          },
        },
      ]);
      await tester.pumpAndSettle();
      expect(find.text('Cancelled'), findsOneWidget);
      expect(
        find.textContaining('delivery failed for revision 3'),
        findsOneWidget,
      );
      expect(find.textContaining('Update needed'), findsOneWidget);
      expect(find.text('Edit'), findsNothing);
      peer.show([cancelled]);
      await tester.pumpAndSettle();
      expect(find.textContaining('delivery failed'), findsNothing);
    },
  );

  testWidgets(
    'a changed event keeps the draft visible but rejects even a late Save',
    (tester) async {
      final peer = await _pump(tester, [event]);
      await _open(tester);
      await _tap(tester, 'Edit');
      await tester.enterText(_field('Title'), 'Revised');
      await tester.pumpAndSettle();
      final save = tester
          .widget<FilledButton>(find.widgetWithText(FilledButton, 'Save'))
          .onPressed!;
      peer.show([
        {...event, 'title': 'Replacement', 'revision': 2},
      ]);
      save();
      await tester.pumpAndSettle();
      expect(find.text('Save'), findsNothing);
      expect(find.textContaining('This event changed'), findsOneWidget);
      expect(find.text('Revised'), findsOneWidget);
      expect(peer.requests, hasLength(1));
      expect(find.text('Replacement'), findsOneWidget);
      final load = tester
          .widget<TextButton>(find.widgetWithText(TextButton, 'Use latest'))
          .onPressed!;
      peer.show([
        {
          ...event,
          'title': 'Newer',
          'description': 'Bring lunch',
          'revision': 3,
          'rsvp': 'maybe',
        },
      ]);
      load();
      await tester.pumpAndSettle();
      expect(find.text('Revised'), findsOneWidget);
      expect(find.text('Newer'), findsOneWidget);
      expect(find.text('Guest: Maybe'), findsOneWidget);
      await _tap(tester, 'Use latest');
      expect(find.text('Revised'), findsNothing);
      expect(find.text('Newer'), findsOneWidget);
      expect(find.text('Bring lunch'), findsOneWidget);
      await tester.enterText(_field('Title'), 'Revised');
      save();
      expect(peer.requests, hasLength(1));
      await _tap(tester, 'Save');
      expect(peer.action['revision'], 3);
      expect(peer.action['description'], 'Bring lunch');
    },
  );

  testWidgets('a resumed edit shows a replacement without granting controls', (
    tester,
  ) async {
    _largeType(tester);
    final peer = await _pump(tester, [event]);
    await _open(tester);
    await scrollToEvent(tester, find.text('Edit'));
    await _tap(tester, 'Edit');
    await tester.enterText(_field('Title'), 'My work');
    await tester.sendKeyEvent(LogicalKeyboardKey.escape);
    await tester.pumpAndSettle();
    final newer = {...event, 'title': 'Changed plans', 'revision': 2};
    peer.show([
      {...newer, 'unsupported': true},
    ]);
    await _open(tester);
    await _tap(tester, 'Resume draft · Planning');
    expect(find.text('My work'), findsOneWidget);
    expect(find.text('Changed plans'), findsOneWidget);
    expect(find.text('Update needed'), findsOneWidget);
    expect(find.text('Use latest'), findsNothing);
    expect(find.text('Save'), findsNothing);
    checkFit(tester, 'unsupported event while editing');
    peer.show([newer]);
    await tester.pumpAndSettle();
    checkFit(tester, 'updated schedule beside the draft');
    await _tap(tester, 'Use latest');
    expect(find.text('Changed plans'), findsOneWidget);
    expect(find.text('My work'), findsNothing);
    expect(peer.requests, hasLength(1));
  });

  testWidgets('cancelling an event leaves the unfinished edit accessible', (
    tester,
  ) async {
    _largeType(tester);
    final peer = await _pump(tester, [event]);
    await _open(tester);
    await scrollToEvent(tester, find.text('Edit'));
    await _tap(tester, 'Edit');
    await tester.enterText(_field('Description'), 'Notes I still need');
    await tester.sendKeyEvent(LogicalKeyboardKey.escape);
    await tester.pumpAndSettle();
    await _open(tester);
    expect(find.textContaining('Resume draft'), findsNothing);
    await scrollToEvent(tester, find.text('Cancel event'));
    await _tap(tester, 'Cancel event');
    checkFit(tester, 'confirm cancellation');
    await _tap(tester, 'Confirm cancellation');
    checkFit(tester, 'pending cancellation');
    peer.show([
      {
        ...event,
        'cancelled': true,
        'revision': 2,
        'controls': [],
        'rsvp': null,
      },
    ], seq: 2);
    await tester.pumpAndSettle();
    checkFit(tester, 'late cancellation');
    await scrollToEvent(
      tester,
      find.text('Resume draft · Planning'),
      back: true,
    );
    await _tap(tester, 'Resume draft · Planning');
    expect(find.text('Notes I still need'), findsOneWidget);
    expect(find.text('Cancelled'), findsOneWidget);
    expect(find.text('Save'), findsNothing);
    expect(find.text('Use latest'), findsNothing);
    checkFit(tester, 'cancelled while editing');
    await _tap(tester, 'Discard draft');
    expect(find.textContaining('Resume draft'), findsNothing);
    expect(peer.requests, hasLength(2));
  });

  testWidgets('a newly occupied create ID explains why Save was refused', (
    tester,
  ) async {
    final peer = await _pump(tester, []);
    await _open(tester);
    await _tap(tester, 'New event');
    await tester.enterText(_field('Title'), 'Lunch');
    peer.show([
      {...event, 'id': peer.store.state.agenda!.draft},
    ]);
    await _tap(tester, 'Save');
    expect(find.textContaining('already in use'), findsOneWidget);
    expect(find.text('Lunch'), findsOneWidget);
    expect(peer.requests, hasLength(1));
  });

  testWidgets(
    'large type in a narrow window: handoff on the right key, RSVP and cancellation',
    (tester) async {
      _largeType(tester);
      final mine = {...event, 'controls': [], 'title': 'p' * 500};
      final peer = await _pump(tester, [
        {...invitation, 'chat': '#work', 'title': 'Hidden'},
        mine,
        invitation,
      ]);
      await _open(tester);
      expect(find.text('Hidden'), findsNothing);
      checkFit(tester, 'large type agenda');
      expect(find.text('Edit'), findsNothing);
      await scrollToEvent(tester, find.text('Maybe'));
      await _tap(tester, 'Maybe');
      expect(peer.action, {
        'op': 'rsvp',
        'chat': '#dev',
        'id': 'meet:α',
        'revision': 1,
        'response': 'maybe',
      });
      final failure = {
        ...invitation,
        'rsvp': 'maybe',
        'handoff_errors': {
          'rsvp': {'reason': 'deferred', 'revision': 1, 'serial': 2},
        },
      };
      peer.show([
        mine,
        {...invitation, 'rsvp': 'maybe'},
      ], seq: 2);
      peer.show([mine, failure], error: 'calendar_handoff_failed');
      await tester.pumpAndSettle();
      expect(find.textContaining('Reply 2 saved here'), findsOneWidget);
      expect(find.textContaining('check storage'), findsOneWidget);
      expect(find.widgetWithText(FilledButton, 'Maybe'), findsOneWidget);
      checkFit(tester, 'large type handoff');
      final decline = tester
          .widget<OutlinedButton>(
            find.widgetWithText(OutlinedButton, 'Decline'),
          )
          .onPressed!;
      peer.show([
        {...invitation, 'revision': 2, 'cancelled': true, 'controls': []},
      ]);
      await tester.pumpAndSettle();
      decline();
      expect(peer.requests, hasLength(2));
      expect(find.text('Cancelled'), findsOneWidget);
      expect(find.text('Going'), findsNothing);
      await scrollToEvent(tester, find.text('New event'), back: true);
      await _tap(tester, 'New event');
      await tester.enterText(_field('Title'), 'Tea');
      await tester.pumpAndSettle();
      peer.pick(CalendarEdge.start, DateTime.utc(2030, 2, 1, 1));
      peer.pick(CalendarEdge.end, DateTime.utc(2030, 2, 1, 2));
      await _tap(tester, 'Save');
      peer.show([mine], seq: 3, error: 'storage');
      await tester.pumpAndSettle();
      expect(find.textContaining('Check disk space'), findsOneWidget);
      expect(find.text('Tea'), findsOneWidget);
      checkFit(tester, 'large type editor with refusal');
      expect(peer.requests, hasLength(3));
      await _tap(tester, 'Discard draft');
    },
  );
}
