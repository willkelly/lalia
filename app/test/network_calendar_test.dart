import 'dart:convert';

import 'package:flutter/material.dart' show FilledButton, Scrollable, Size;
import 'package:flutter_test/flutter_test.dart';
import 'package:lalia/core/protocol.dart';
import 'package:lalia/ui/calendar_time.dart';
import 'package:lalia/ui/model.dart';
import 'package:lalia/ui/store.dart';

import 'scale_test.dart' show checkFit;
import 'support/app.dart';
import 'support/calendar.dart';
import 'support/player.dart' show Staged;
import 'support/shared_screens.dart' show scrollToEvent;

const _chat = '#general';
const _resolve = 'Resolve shown alternatives';
const _open = ShowCalendar(_chat, time: (nowMs: 0, offset: utcOffset));
final _device = '1' * 64;
final _account = 'a' * 64;
final _sam = 'b' * 64;
final _other = 'bbbbbbbb${'c' * 56}';
final _first = {
  ...invitation,
  'chat': _chat,
  'organizer': _sam,
  'schedule_id': '4' * 64,
  'attendees': [],
};
final _second = {..._first, 'organizer': _other, 'schedule_id': '5' * 64};
final _own = {
  ...event,
  'chat': _chat,
  'organizer': _account,
  'schedule_id': '6' * 64,
  'rsvp': null,
  'attendees': [],
};
final _alternative = {
  ..._first,
  'schedule_id': '7' * 64,
  'controls': [],
  'title': 'Lunch',
  'all_day': true,
  'start_date_ms': DateTime.utc(2032, 2, 29).millisecondsSinceEpoch,
  'end_date_ms': DateTime.utc(2032, 3, 1).millisecondsSinceEpoch,
}..removeWhere((k, _) => k == 'start_ms' || k == 'end_ms');

Map<String, String> _reply(String account, String response) => {
  'account': account,
  'response': response,
};

class _Network extends Staged {
  int rev = 0;
  void push(
    List<Map<String, Object?>>? rows, {
    int? seq,
    String? error,
    bool readOnly = false,
    bool general = true,
  }) {
    out.add(
      Snapshot.decode(
        jsonEncode({
          'rev': ++rev,
          'seq': seq,
          'error': error,
          'online': false,
          'network_id': '0' * 64,
          'local_endpoint': _device,
          'network_names': {
            _device: {'account': _account, 'self_name': 'Me'},
            '2' * 64: {'account': _sam, 'local_label': 'Sam'},
            '3' * 64: {'account': _sam, 'self_name': 'Other device'},
            '7' * 64: {'account': _other, 'self_name': 'Sam'},
          },
          if (readOnly) 'network_read_only': 'Membership paused',
          if (general) 'default_chat': _chat,
          'chats': [
            if (general) {...generalChannel.toJson(), 'encrypted': true},
            safeChannel.toJson(),
          ],
          'routes': {},
          'rows': [],
          'calendar': ?rows,
        }),
      ),
    );
  }

  List<Object?> get actions => [
    for (final (command, _) in asked('calendar')) command.args['action'],
  ];
  int get lastSeq => asked('calendar').last.$2;
}

Store _store(_Network core) {
  final store = Store(core, clientId: 't');
  addTearDown(core.close);
  addTearDown(store.dispose);
  return store;
}

CalendarDialog _view(Store store) {
  final view = store.state.dialog;
  if (view is! CalendarDialog) fail('Calendar did not open');
  return view;
}

Future<void> _reveal(WidgetTester tester, String label) async {
  final target = find.text(label);
  await Scrollable.ensureVisible(tester.element(target), alignment: 0.5);
  await tester.pumpAndSettle();
  expect(target.hitTestable(), findsOneWidget);
}

Future<void> _tap(WidgetTester tester, String label) async {
  await _reveal(tester, label);
  await tester.tap(find.text(label));
  await tester.pumpAndSettle();
}

void main() {
  test('invalid network rows stay on the wire without authorizing writes', () {
    final core = _Network();
    final store = _store(core);
    final answer = _reply(_account, 'going');
    for (final bad in [
      {..._first}..remove('schedule_id'),
      {..._first, 'schedule_id': 'A' * 64},
      {..._first, 'organizer': 'short'},
      {..._first, 'chat': safeChannel.id},
      {
        ..._first,
        'attendees': [answer, answer],
      },
      {
        ..._first,
        'attendees': [_reply('short', 'maybe')],
      },
      {
        ..._first,
        'attendees': [_reply(_account, 'sometimes')],
      },
    ]) {
      core.push([bad, _second]);
      final snapshot = store.state.core;
      expect(snapshot.calendarError, 'invalid_calendar');
      expect(snapshot.calendar!.single.organizer, _other);
      expect(snapshot.unprompted.toJson()['calendar'], [bad, _second]);
    }
    core.push([
      _first,
      {..._second, 'schedule_id': _first['schedule_id']},
      _own,
    ]);
    expect(store.state.core.calendarError, 'invalid_calendar');
    expect(store.state.core.calendar!.single.organizer, _account);
  });

  test('malformed disputes isolate the occurrence and preserve the wire', () {
    final core = _Network();
    final store = _store(core);
    final dispute = {
      ..._first,
      'disputed': true,
      'alternatives': [_alternative],
    };
    for (final bad in [
      {...dispute, 'disputed': 'yes'},
      {...dispute, 'disputed': false},
      {...dispute, 'alternatives': null},
      {...dispute, 'alternatives_omitted': -1},
      {...dispute, 'alternatives_omitted': '2'},
      {
        ...dispute,
        'alternatives': [
          for (var i = 0; i < 9; i++)
            {..._alternative, 'schedule_id': '${i + 7}'.padLeft(64, '0')},
        ],
      },
      for (final item in [
        null,
        {..._alternative, 'chat': '#dev'},
        {..._alternative, 'id': 'other'},
        {..._alternative, 'mine': true},
        {..._alternative, 'organizer': _other},
        {..._alternative, 'revision': 0},
        {..._alternative, 'schedule_id': _first['schedule_id']},
        {..._alternative, 'schedule_id': 'short'},
        {..._alternative, 'end_date_ms': 1},
        {
          ..._alternative,
          'alternatives': [_alternative],
        },
        {
          ..._alternative,
          'controls': ['rsvp'],
        },
        {
          ..._alternative,
          'attendees': [_reply(_account, 'going')],
        },
        {..._alternative, 'unsupported': true}..remove('cancelled'),
      ])
        {
          ...dispute,
          'alternatives': [item],
        },
    ]) {
      core.push([bad, _second]);
      final snapshot = store.state.core;
      expect(snapshot.calendarError, 'invalid_calendar', reason: '$bad');
      expect(snapshot.calendar!.single.organizer, _other);
      expect(snapshot.unprompted.toJson()['calendar'], [bad, _second]);
    }
    core.push([
      {..._second, 'schedule_id': _alternative['schedule_id']},
      dispute,
      _own,
    ]);
    expect(store.state.core.calendarError, 'invalid_calendar');
    expect(store.state.core.calendar!.single.organizer, _account);
  });

  testWidgets('competing invitations show both schedules but only one RSVP', (
    tester,
  ) async {
    final core = _Network();
    addTearDown(core.close);
    final store = await pumpApp(tester, core: core);
    final dispute = {
      ..._first,
      'disputed': true,
      'alternatives': [_alternative],
    };
    core.push([dispute]);
    store.dispatch(const SelectChat(_chat));
    store.dispatch(_open);
    await tester.pumpAndSettle();
    expect(store.state.core.unprompted.toJson()['calendar'], [dispute]);
    expect(find.textContaining('Disputed · Current schedule'), findsOneWidget);
    expect(find.text('Dinner'), findsOneWidget);
    expect(find.textContaining('Start: 2027-01-15'), findsOneWidget);
    expect(find.textContaining('Disputed · Alternative'), findsOneWidget);
    expect(find.text('Lunch'), findsOneWidget);
    expect(find.text('All day · 2032-02-29'), findsOneWidget);
    expect(find.text('You: No reply yet'), findsNothing);
    expect(find.text('Maybe'), findsOneWidget);
    expect(find.text('Edit'), findsNothing);
    final loser = store.state.core.calendar!.single.alternatives.single;
    store.dispatch(
      Schedule(_view(store), CalendarAction.rsvp(loser, Rsvp.going)),
    );
    expect(core.actions, isEmpty);
    await tester.tap(find.text('Maybe'));
    expect(
      core.actions.single,
      containsPair('schedule_id', _first['schedule_id']),
    );
    expect(core.actions.single, isNot(contains('resolves')));

    core.push([
      {
        ...dispute,
        'unsupported': true,
        'cancelled': true,
        'revision': 2,
        'schedule_id': '8' * 64,
        'controls': [],
      },
    ], seq: core.lastSeq);
    await tester.pumpAndSettle();
    expect(
      find.textContaining('Disputed · Current schedule · Revision 2'),
      findsOneWidget,
    );
    expect(find.text('Update needed'), findsOneWidget);
    expect(find.text('Cancelled'), findsOneWidget);
    expect(find.textContaining('Start:'), findsNothing);
    expect(find.text('All day · 2032-02-29'), findsOneWidget);
    expect(find.text('Maybe'), findsNothing);
    checkFit(tester, 'disputed unsupported cancellation');
  });

  testWidgets('disputed edits and cancellations fit at 320×480 with 3× text', (
    tester,
  ) async {
    tester.platformDispatcher.textScaleFactorTestValue = 3;
    addTearDown(tester.platformDispatcher.clearTextScaleFactorTestValue);
    final core = _Network();
    addTearDown(core.close);
    final store = await pumpApp(tester, core: core, size: const Size(320, 480));
    core.push([
      {
        ..._own,
        'revision': 2,
        'disputed': true,
        'alternatives': [
          for (var i = 1; i <= 8; i++)
            {
              ..._own,
              'title': 'Edit $i',
              'revision': 2,
              'schedule_id': '${9 - i}'.padLeft(64, '0'),
              'controls': [],
              'start_ms': DateTime.utc(2032, 4, i).millisecondsSinceEpoch,
              'end_ms': DateTime.utc(2032, 4, i, 1).millisecondsSinceEpoch,
              'cancelled': i == 7,
              if (i == 8) 'unsupported': true,
            },
        ],
        'alternatives_omitted': 3,
      },
    ]);
    store.dispatch(const SelectChat(_chat));
    store.dispatch(_open);
    await tester.pumpAndSettle();
    expect(store.state.core.calendarError, isNull);
    await scrollToEvent(tester, find.text('Planning'));
    expect(find.textContaining('Disputed · Alternative'), findsNWidgets(8));
    expect(find.text('Edit'), findsOneWidget);
    expect(find.text('Cancel event'), findsOneWidget);
    expect(find.text('Cancelled'), findsOneWidget);
    expect(find.textContaining('Start: 2032-04-07'), findsOneWidget);
    expect(find.textContaining('Start: 2032-04-08'), findsNothing);
    expect(find.text('Update needed'), findsOneWidget);
    checkFit(tester, 'disputed schedules');
    for (final label in [
      'Planning',
      'Edit 7',
      'Edit 8',
      '3 more alternatives not shown.',
      'Planning',
    ]) {
      await _reveal(tester, label);
    }
    await tester.tap(find.text('Planning'));
    await tester.pumpAndSettle();
    expect(find.textContaining('Schedule ID:'), findsNWidgets(9));
    checkFit(tester, 'expanded disputed schedules');
    final loser = store.state.core.calendar!.single.alternatives.first;
    final view = _view(store);
    store.dispatch(CalendarEdit(view, loser));
    store.dispatch(Schedule(view, CalendarAction.cancel(loser)));
    expect(store.state.agenda!.editing, isFalse);
    expect(core.actions, isEmpty);

    Future<void> tap(String label) => _tap(tester, label);
    await tap('Edit');
    expect(find.textContaining('Schedule ID:'), findsNWidgets(8));
    expect(
      find.textContaining('only the readable alternatives shown'),
      findsOneWidget,
    );
    await _reveal(tester, '3 more alternatives not shown.');
    checkFit(tester, 'disputed editor');
    await tap('Save');
    expect(find.textContaining('Change the event or select'), findsOneWidget);
    expect(core.actions, isEmpty);
    await tap(_resolve);
    expect(find.textContaining('Change the event or select'), findsNothing);
    await tap(_resolve);
    await tap('Save');
    expect(core.actions, isEmpty);
    await tap(_resolve);
    await tap('Save');
    expect(core.actions.single, {
      'op': 'edit',
      'chat': _chat,
      'id': 'meet:α',
      'revision': 2,
      'schedule_id': _own['schedule_id'],
      'title': 'Planning',
      'description': 'Bring notes',
      'start_ms': 1800000000001,
      'end_ms': 1800001800002,
      'resolves': [for (var i = 2; i <= 8; i++) '$i'.padLeft(64, '0')],
    });
    // An edit on another device kept the same details and the dispute.
    core.push([
      {
        ...store.state.core.calendar!.single.toJson(),
        'revision': 3,
        'schedule_id': 'a' * 64,
      },
    ], seq: core.lastSeq);
    await tester.pumpAndSettle();
    expect(find.text('Event saved here.'), findsNothing);
    expect(
      find.textContaining('Your draft has not been saved'),
      findsOneWidget,
    );
  });

  testWidgets('resolve on and after cancellation at 320×480 with 3× text', (
    tester,
  ) async {
    tester.platformDispatcher.textScaleFactorTestValue = 3;
    addTearDown(tester.platformDispatcher.clearTextScaleFactorTestValue);
    final core = _Network();
    addTearDown(core.close);
    final store = await pumpApp(tester, core: core, size: const Size(320, 480));
    Map<String, Object?> alternative(String digit) => {
      ..._own,
      'controls': [],
      'title': 'Plan $digit',
      'schedule_id': digit * 64,
    };
    final opaque = {...alternative('b'), 'unsupported': true};
    final shown = [alternative('f'), opaque, alternative('a')];
    final dispute = {
      ..._own,
      'disputed': true,
      'alternatives': shown,
      'alternatives_omitted': 1,
    };
    core.push([dispute]);
    store.dispatch(const SelectChat(_chat));
    store.dispatch(_open);
    await tester.pumpAndSettle();
    final view = _view(store);
    final original = store.state.core.calendar!.single;
    Future<void> tap(String label) => _tap(tester, label);
    await scrollToEvent(tester, find.text('Cancel event'));
    await tap('Cancel event');
    expect(find.text('Update needed'), findsOneWidget);
    expect(find.text('1 more alternative not shown.'), findsOneWidget);
    checkFit(tester, 'cancel with alternatives');
    store.dispatch(
      Schedule(view, CalendarAction.cancel(original, resolveShown: true)),
    );
    expect(core.actions, isEmpty);
    await tap(_resolve);
    // The next snapshot may add siblings without changing the current ID.
    final late = alternative('d');
    core.push([
      {
        ...dispute,
        'alternatives': [late, ...shown],
      },
    ]);
    await tester.pumpAndSettle();
    expect(find.text('Plan d'), findsNothing);
    expect(find.text('Plan f'), findsOneWidget);
    store.dispatch(Schedule(view, CalendarAction.cancel(original)));
    expect(core.actions, isEmpty);
    await tap('Confirm cancellation');
    expect(core.actions.single, {
      'op': 'cancel',
      'chat': _chat,
      'id': 'meet:α',
      'revision': 1,
      'schedule_id': _own['schedule_id'],
      'resolves': ['a' * 64, 'f' * 64],
    });

    final cancelled = {
      ...dispute,
      'cancelled': true,
      'revision': 2,
      'controls': ['cancel'],
      'schedule_id': '7' * 64,
      'alternatives': [opaque, late],
    };
    core.push([cancelled], seq: core.lastSeq);
    await tester.pumpAndSettle();
    expect(find.text('Cancelled'), findsOneWidget);
    expect(find.text('Edit'), findsNothing);
    expect(find.text('Cancel event'), findsNothing);
    await tap('Resolve alternatives');
    await _reveal(tester, 'This event will stay cancelled.');
    checkFit(tester, 'resolve after cancellation');
    final current = store.state.core.calendar!.single;
    expect(
      store.state.canSchedule(view, CalendarAction.cancel(current)),
      isFalse,
    );
    await tap('Confirm resolution');
    expect(core.actions, hasLength(1));
    await tap(_resolve);
    await tap('Confirm resolution');
    expect(core.actions.last, {
      'op': 'cancel',
      'chat': _chat,
      'id': 'meet:α',
      'revision': 2,
      'schedule_id': cancelled['schedule_id'],
      'resolves': ['d' * 64],
    });
    core.push([
      {
        ...cancelled,
        'revision': 3,
        'schedule_id': '8' * 64,
        'alternatives': [opaque],
      },
    ], seq: core.lastSeq);
    await tester.pumpAndSettle();
    expect(find.text('Cancelled'), findsOneWidget);
    expect(find.text('Resolve alternatives'), findsNothing);
    expect(find.text('Update needed'), findsOneWidget);
    expect(find.text('Plan d'), findsNothing);
    expect(store.state.calendarRequest!.error, isNull);
  });

  test('opaque alternatives never authorize a resolution', () {
    final core = _Network();
    final store = _store(core);
    core.push([
      {
        ..._own,
        'disputed': true,
        'alternatives': [
          {
            ..._own,
            'schedule_id': 'd' * 64,
            'controls': [],
            'unsupported': true,
          },
        ],
      },
    ]);
    store.dispatch(const SelectChat(_chat));
    store.dispatch(_open);
    final view = _view(store);
    final row = store.state.core.calendar!.single;
    expect(store.state.canSchedule(view, CalendarAction.cancel(row)), isTrue);
    for (final action in [
      CalendarAction.edit(row, row.details!, resolveShown: true),
      CalendarAction.cancel(row, resolveShown: true),
    ]) {
      expect(store.state.canSchedule(view, action), isFalse);
      expect(action.toJson(), isNot(contains('resolves')));
    }
  });

  testWidgets('a signed edit resolves only the alternatives in its draft', (
    tester,
  ) async {
    final core = _Network();
    addTearDown(core.close);
    final store = await pumpApp(tester, core: core);
    final shown = {
      ..._own,
      'schedule_id': 'f' * 64,
      'controls': [],
      'title': 'Original alternative',
    };
    final dispute = {
      ..._own,
      'disputed': true,
      'alternatives': [shown],
    };
    core.push([dispute]);
    store.dispatch(const SelectChat(_chat));
    store.dispatch(_open);
    await tester.pumpAndSettle();
    final view = _view(store);
    store.dispatch(CalendarEdit(view, store.state.core.calendar!.single));
    store.dispatch(CalendarTyped(view, CalendarField.title, 'Revised plan'));
    await tester.pumpAndSettle();
    await tester.ensureVisible(find.text(_resolve));
    await tester.tap(find.text(_resolve));
    await tester.pumpAndSettle();
    final late = {
      ...shown,
      'title': 'New alternative',
      'schedule_id': 'a' * 64,
    };
    core.push([
      {
        ...dispute,
        'alternatives': [late, shown],
      },
    ]);
    await tester.pumpAndSettle();
    expect(find.text('Original alternative'), findsOneWidget);
    expect(find.text('New alternative'), findsNothing);
    await tester.ensureVisible(find.text('Save'));
    await tester.tap(find.text('Save'));
    expect(core.actions.single, containsPair('title', 'Revised plan'));
    expect(
      core.actions.single,
      containsPair('resolves', [shown['schedule_id']]),
    );
    core.push([
      {
        ...dispute,
        'title': 'Revised plan',
        'schedule_id': '8' * 64,
        'revision': 2,
        'alternatives': [late],
      },
    ], seq: core.lastSeq);
    await tester.pumpAndSettle();
    expect(find.text('Event saved here.'), findsOneWidget);
    expect(find.text('Original alternative'), findsNothing);
    expect(find.text('New alternative'), findsOneWidget);

    core.push([
      {..._own, 'disputed': true, 'alternatives_omitted': 1},
    ]);
    store.dispatch(CalendarEdit(view, store.state.core.calendar!.single));
    await tester.pumpAndSettle();
    expect(find.text('1 more alternative not shown.'), findsOneWidget);
    expect(find.text(_resolve), findsNothing);
  });

  test(
    'a new draft requires fresh consent and unsupported edits cannot save',
    () {
      final core = _Network();
      final store = _store(core);
      final dispute = {
        ..._own,
        'disputed': true,
        'alternatives': [
          {..._own, 'controls': [], 'schedule_id': 'c' * 64},
        ],
      };
      core.push([dispute]);
      store.dispatch(const SelectChat(_chat));
      store.dispatch(_open);
      final view = _view(store);
      CalendarRow current() => store.state.core.calendar!.single;
      void save() =>
          store.dispatch(CalendarSave(view, store.state.agenda!.draft!));
      store.dispatch(CalendarEdit(view, current()));
      final draft = store.state.agenda!.draft!;
      final resolve = CalendarResolve(view, draft, true);
      store.dispatch(resolve);
      core.push([
        {...dispute, 'unsupported': true},
      ]);
      save();
      expect(core.actions, isEmpty);
      final next = {...dispute, 'schedule_id': '9' * 64};
      core.push([next]);
      store.dispatch(CalendarUseLatest(view, draft, current()));
      store.dispatch(resolve);
      save();
      expect(core.actions, isEmpty);
      store.dispatch(CalendarTyped(view, CalendarField.title, 'Changed'));
      save();
      expect(core.actions.single, containsPair('title', 'Changed'));
      expect(core.actions.single, isNot(contains('resolves')));
      core.push([next], seq: core.lastSeq, error: 'not_saved');
      store.dispatch(CalendarDecide(view, CalendarChoice.back));
      final row = current();
      store.dispatch(CalendarCancel(view, row));
      store.dispatch(Schedule(view, CalendarAction.cancel(row)));
      expect(core.actions.last, containsPair('op', 'cancel'));
      expect(core.actions.last, isNot(contains('resolves')));
    },
  );

  test('same client ID and revision, independent replies and receipts', () {
    final core = _Network();
    final store = _store(core);
    core.push([_first, _second, _own]);
    store.dispatch(const SelectChat(_chat));
    store.dispatch(_open);
    final view = _view(store);
    final rows = store.state.core.calendar!;
    Schedule going(CalendarRow row) =>
        Schedule(view, CalendarAction.rsvp(row, Rsvp.going));
    store.dispatch(going(rows[0]));
    final first = core.lastSeq;
    store.dispatch(going(rows[1]));
    final second = core.lastSeq;
    store.dispatch(going(rows[0]));
    expect(core.actions, [
      for (final row in [_first, _second])
        {
          'op': 'rsvp',
          'chat': _chat,
          'id': 'meet:α',
          'revision': 1,
          'schedule_id': row['schedule_id'],
          'response': 'going',
        },
    ]);
    final accepted = {
      ..._second,
      'rsvp': 'going',
      'attendees': [_reply(_account, 'going')],
    };
    core.push([accepted, _own], seq: first);
    expect(store.state.requestFor(rows[0])!.error, 'unconfirmed');
    expect(store.state.requestFor(rows[1])!.done, isFalse);
    core.push([_first, accepted, _own], seq: second);
    expect(store.state.requestFor(rows[1])!.done, isTrue);
    expect(store.state.requestFor(rows[1])!.error, isNull);
    store.dispatch(going(rows[0]));
    expect(core.actions, hasLength(2));
    // A different signed schedule, even with identical fields and the
    // requested answer, cannot confirm the missing receipt.
    core.push([
      {...accepted, 'organizer': _sam, 'schedule_id': '8' * 64},
    ]);
    expect(store.state.requestFor(rows[0])!.error, 'stale_revision');
    core.push([
      {..._first, 'schedule_id': '8' * 64},
    ]);
    store.dispatch(going(rows[0]));
    expect(core.actions, hasLength(2));
    store.dispatch(going(store.state.core.calendar!.single));
    expect(core.actions.last, containsPair('schedule_id', '8' * 64));
  });

  test(
    'account owner creates, edits and cancels only the displayed schedule',
    () {
      final core = _Network();
      final store = _store(core);
      core.push([]);
      store.dispatch(const SelectChat(_chat));
      store.dispatch(_open);
      final view = _view(store);
      void type(CalendarField field, String text) =>
          store.dispatch(CalendarTyped(view, field, text));
      void save() =>
          store.dispatch(CalendarSave(view, store.state.agenda!.draft!));
      store.dispatch(CalendarEdit(view));
      type(CalendarField.title, 'Holiday');
      store.dispatch(CalendarDecide(view, CalendarChoice.toggleAllDay));
      store.dispatch(
        CalendarPicked(
          view,
          store.state.agenda!.draft!,
          CalendarEdge.start,
          DateTime.utc(2032, 2, 29),
        ),
      );
      save();
      final id = store.state.agenda!.draft!;
      final start = DateTime.utc(2032, 2, 29).millisecondsSinceEpoch;
      final end = DateTime.utc(2032, 3, 1).millisecondsSinceEpoch;
      final create = {
        'op': 'create',
        'chat': _chat,
        'id': id,
        'title': 'Holiday',
        'all_day': true,
        'start_ms': start,
        'end_ms': end,
      };
      expect(core.actions.single, create);
      final own = {
        ..._own,
        'id': id,
        'title': 'Holiday',
        'description': null,
        'all_day': true,
        'start_date_ms': start,
        'end_date_ms': end,
      }..removeWhere((key, _) => key == 'start_ms' || key == 'end_ms');
      core.push([own], seq: core.lastSeq);
      expect(store.state.agenda!.editing, isFalse);
      final original = store.state.core.calendar!.single;
      store.dispatch(CalendarEdit(view, original));
      type(CalendarField.title, 'Trip');
      final fork = {...own, 'schedule_id': '7' * 64};
      core.push([fork]);
      save();
      expect(core.actions, hasLength(1));
      store.dispatch(
        CalendarUseLatest(
          view,
          store.state.agenda!.draft!,
          store.state.core.calendar!.single,
        ),
      );
      type(CalendarField.title, 'Trip');
      core.push([fork], readOnly: true);
      type(CalendarField.title, 'Blocked');
      save();
      expect(core.actions, hasLength(1));
      core.push([fork]);
      save();
      expect(core.actions.last, {
        ...create,
        'title': 'Trip',
        'op': 'edit',
        'revision': 1,
        'schedule_id': fork['schedule_id'],
      });
      final moved = {
        ...fork,
        'revision': 2,
        'title': 'Trip',
        'schedule_id': '8' * 64,
      };
      core.push([moved], seq: core.lastSeq);
      final latest = store.state.core.calendar!.single;
      store.dispatch(CalendarCancel(view, latest));
      core.push([
        {...moved, 'schedule_id': '9' * 64},
      ]);
      store.dispatch(Schedule(view, CalendarAction.cancel(latest)));
      expect(core.actions, hasLength(2));
      final current = store.state.core.calendar!.single;
      store.dispatch(CalendarCancel(view, current));
      store.dispatch(Schedule(view, CalendarAction.cancel(current)));
      expect(core.actions.last, {
        'op': 'cancel',
        'chat': _chat,
        'id': id,
        'revision': 2,
        'schedule_id': '9' * 64,
      });
    },
  );

  testWidgets('General displays account replies and pauses all edits', (
    tester,
  ) async {
    final core = _Network();
    addTearDown(core.close);
    final store = await pumpApp(tester, core: core);
    core.push(null);
    await tester.pumpAndSettle();
    expect(byId('calendar:$_chat'), findsNothing);
    store.dispatch(_open);
    expect(store.state.dialog, isNull);
    final invitation = {
      ..._first,
      'rsvp_reset': true,
      'attendees': [_reply(_other, 'going'), _reply('e' * 64, 'declined')],
    };
    core.push([invitation]);
    await tester.tap(await headerAction(tester, _chat, 'calendar'));
    await tester.pumpAndSettle();
    final view = _view(store);
    final row = store.state.core.calendar!.single;
    expect(
      find.textContaining('Invited by \u2068Sam\u2069 · #1'),
      findsOneWidget,
    );
    expect(find.textContaining('Sam\u2069 · #2: Going'), findsOneWidget);
    expect(find.text('Unnamed member: Declined'), findsOneWidget);
    expect(
      find.textContaining('previous reply no longer counts'),
      findsOneWidget,
    );
    await tester.tap(find.text('Maybe'));
    core.push([
      {
        ..._first,
        'rsvp': 'maybe',
        'attendees': [_reply(_account, 'maybe')],
      },
    ], seq: core.lastSeq);
    await tester.pumpAndSettle();
    expect(find.widgetWithText(FilledButton, 'Maybe'), findsOneWidget);
    expect(find.textContaining('reply was saved'), findsOneWidget);
    core.push([_own, invitation], readOnly: true);
    await tester.pumpAndSettle();
    expect(
      find.descendant(
        of: byId('dialog'),
        matching: find.text('Read-only: Membership paused'),
      ),
      findsOneWidget,
    );
    expect(find.text('Organized by you'), findsOneWidget);
    for (final label in ['New event', 'Edit', 'Cancel event', 'Maybe']) {
      expect(find.text(label), findsNothing);
    }
    store.dispatch(CalendarEdit(view));
    store.dispatch(CalendarEdit(view, store.state.core.calendar!.first));
    expect(store.state.agenda!.editing, isFalse);
    store.dispatch(Schedule(view, CalendarAction.rsvp(row, Rsvp.going)));
    expect(core.actions, hasLength(1));
    core.push(null, general: false);
    await tester.pumpAndSettle();
    expect(store.state.dialog, isNull);
    core.push([invitation]);
    store.dispatch(SelectChat(safeChannel.id));
    store.dispatch(ShowCalendar(safeChannel.id, time: _open.time));
    await tester.pumpAndSettle();
    expect(store.state.activeChat, safeChannel.id);
    expect(store.state.dialog, isNull);
    expect(byId('calendar:${safeChannel.id}'), findsNothing);
    expect(find.text('Dinner'), findsNothing);
  });
}
