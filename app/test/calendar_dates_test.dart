import 'dart:convert';

import 'package:flutter_test/flutter_test.dart';
import 'package:hegeltest_flutter/hegeltest_flutter.dart'
    show integers, sampled;
import 'package:lalia/core/protocol.dart';
import 'package:lalia/ui/calendar_time.dart';
import 'package:lalia/ui/model.dart';

import 'support/calendar.dart';
import 'support/hegel.dart';

class _Draft {
  _Draft(String from, String to, {int shift = 0}) {
    _fire(CoreSnapshot(calendar(1, [])));
    _fire(ShowCalendar('#dev', time: (nowMs: 0, offset: (_) => shift)));
    final view = _state.dialog;
    if (view is! CalendarDialog) fail('Expected calendar');
    _view = view;
    _fire(CalendarEdit(view));
    _fire(CalendarTyped(view, CalendarField.title, 'Holiday'));
    _fire(CalendarTyped(view, CalendarField.start, from));
    _fire(CalendarTyped(view, CalendarField.end, to));
  }

  var _state = UiState(clientId: 'me');
  late final CalendarDialog _view;
  void _fire(UiEvent event) => _state = step(_state, event).state;
  CalendarAgenda get agenda => _state.agenda!;
  String get start => agenda.fields[CalendarField.start]!;
  String get end => agenda.fields[CalendarField.end]!;
  void toggle() => _fire(CalendarDecide(_view, CalendarChoice.toggleAllDay));
  void lastDay(String day) =>
      _fire(CalendarTyped(_view, CalendarField.end, day));
  Map<String, Object?>? save() {
    final result = step(_state, CalendarSave(_view, agenda.draft!));
    _state = result.state;
    if (result.effects.isEmpty) {
      expect(agenda.problem, isNotEmpty);
      return null;
    }
    final sent = result.effects.whereType<SendCommand>().single;
    expect(sent.command.op, 'calendar');
    expect(
      sent.command.args['action'],
      _state.calendarRequest!.action.toJson(),
    );
    return _state.calendarRequest!.action.toJson();
  }
}

void main() {
  const day = Duration.millisecondsPerDay;
  final dates = {
    ...event,
    'all_day': true,
    'start_date_ms': -day,
    'end_date_ms': day,
    'future': [1, 2],
  }..removeWhere((key, _) => key == 'start_ms' || key == 'end_ms');
  final timed = {...event, 'start_ms': -day, 'end_ms': day};

  property('all-day edits preserve written clocks and offsets', (tc) {
    const limit = calendarLimitMs ~/ day;
    final start = tc.draw(integers(min: -limit, max: limit - 31)) * day;
    final days = tc.draw(integers(min: 0, max: 30));
    final shift = tc.draw(integers(min: -48, max: 56)) * 900000;
    String zone() => tc.draw(sampled(['Z', '+05:45', '-03:30', '+14:00', '']));
    final first = civilDate(start);
    final startClock = tc.draw(sampled(['T00:00', ' 21:37:08.123']));
    final from = '$first$startClock${zone()}';
    final (clock, midnight) = tc.draw(
      sampled([
        ('T00:00', true),
        (' 00:00:00.000', true),
        ('T00:00:00.001', false),
        (' 00:01', false),
        ('T23:59:59.999', false),
      ]),
    );
    final suffix = '$clock${zone()}';
    final to = '${civilDate(start + days * day)}$suffix';
    final last = start + (midnight && days > 0 ? days - 1 : days) * day;
    final edited = start + tc.draw(integers(min: 0, max: 30)) * day;
    final draft = _Draft(from, to, shift: shift)..toggle();
    expect(draft.agenda.allDay, isTrue);
    expect(draft.start, first);
    expect(draft.end, last == start ? '' : civilDate(last));
    draft.toggle();
    expect(draft.start, from);
    expect(draft.end, to);

    draft.toggle();
    draft.lastDay(civilDate(edited));
    draft.toggle();
    expect(draft.start, from);
    expect(draft.end, '${civilDate(midnight ? edited + day : edited)}$suffix');
    draft.toggle();
    final wire = draft.save()!;
    expect(wire['all_day'], isTrue);
    expect(wire['start_ms'], start);
    expect(wire['end_ms'], edited + day);
  });

  test('only an explicit last day completes an unfinished interval', () {
    const from = '2030-12-25T00:00-08:00';
    for (final to in ['', from]) {
      final draft = _Draft(from, to)..toggle();
      expect(draft.end, '');
      draft.toggle();
      expect(draft.end, to);
      draft.toggle();
      draft.lastDay('2030-12-25');
      draft.toggle();
      expect(
        draft.end,
        to.isEmpty ? '2030-12-25 10:00' : '2030-12-26T00:00-08:00',
      );
    }
  });

  test('the last day must leave room for the following midnight', () {
    final draft = _Draft('-271821-04-20T00:00Z', '-271821-04-21T00:00+05:45');
    draft.toggle();
    draft.lastDay('275760-09-13');
    draft.toggle();
    expect(draft.agenda.allDay, isTrue);
    expect(draft.agenda.problem, contains('following midnight'));
    expect(draft.start, '-271821-04-20');
    expect(draft.end, '275760-09-13');
    expect(draft.save(), isNull);

    draft.lastDay('275760-09-12');
    draft.toggle();
    expect(draft.agenda.problem, isNull);
    expect(draft.end, '275760-09-13T00:00+05:45');
    draft.toggle();
    final wire = draft.save()!;
    expect(wire['start_ms'], -calendarLimitMs);
    expect(wire['end_ms'], calendarLimitMs);
  });

  property('dates precede the local day’s timed events, not yesterday’s', (tc) {
    final midnight = tc.draw(integers(min: -20000, max: 40000)) * day;
    final shift = tc.draw(integers(min: -48, max: 56)) * 900000;
    final instant = midnight - shift;
    final snapshot = calendar(
      1,
      [
        {
          ...timed,
          'id': 'yesterday',
          'start_ms': instant - 1,
          'end_ms': instant,
        },
        {
          ...timed,
          'id': 'midnight',
          'start_ms': instant,
          'end_ms': instant + 1,
        },
        {
          ...dates,
          'id': 'today',
          'start_date_ms': midnight,
          'end_date_ms': midnight + day,
        },
      ]..sort((a, b) {
        int start(Map<String, Object?> r) => switch (r['id']) {
          'today' => midnight,
          'midnight' => instant,
          _ => instant - 1,
        };
        return start(a).compareTo(start(b));
      }),
    );
    final agenda = CalendarAgenda('#dev', (
      nowMs: instant,
      offset: (_) => shift,
    ));
    expect(agenda.events(snapshot).map((r) => r.id), [
      'yesterday',
      'today',
      'midnight',
    ]);
  });

  test('today and phase use local civil boundaries on both sides of UTC', () {
    final row = CalendarRow.fromJson(dates);
    for (final shift in [-11, 14]) {
      final zone = Duration(hours: shift).inMilliseconds;
      for (final (wall, phase) in [
        (-day - 1, EventPhase.future),
        (-day, EventPhase.ongoing),
        (day - 1, EventPhase.ongoing),
        (day, EventPhase.past),
      ]) {
        final agenda = CalendarAgenda('#dev', (
          nowMs: wall - zone,
          offset: (_) => zone,
        ));
        expect(agenda.phase(row.details!), phase);
        expect(agenda.isToday(row.details!), phase == EventPhase.ongoing);
        expect(allDayLabel(row.details!), 'All day · 1969-12-31 – 1970-01-01');
      }
    }
  });

  test('dates and equal midnight instants remain distinct on save', () {
    final snapshot = Snapshot.decode(jsonEncode(calendar(1, [dates]).toJson()));
    final row = snapshot.calendar!.single;
    expect(row.toJson(), dates);
    expect(row.details!.allDay, isTrue);
    final other = CalendarRow.fromJson(timed);
    expect(other.details!.allDay, isFalse);
    final create = CalendarAction.create(row.chat, row.id, row.details!);
    expect(create.allowed([]), isTrue);
    expect(create.saved([row]), isTrue);
    expect(create.saved([other]), isFalse);
    expect(create.toJson(), {
      'op': 'create',
      'chat': '#dev',
      'id': 'meet:α',
      'title': 'Planning',
      'description': 'Bring notes',
      'all_day': true,
      'start_ms': -day,
      'end_ms': day,
    });
    final edit = CalendarAction.edit(other, row.details!);
    expect(edit.toJson(), {...create.toJson(), 'op': 'edit', 'revision': 1});
    expect(edit.allowed([other]), isTrue);
    expect(edit.allowed([row]), isFalse);
    expect(
      CalendarAction.edit(row, other.details!).toJson(),
      isNot(contains('all_day')),
    );
    expect(CalendarAction.cancel(row).toJson(), isNot(contains('all_day')));
  });

  test('both boundaries must be whole dates, even before the epoch', () {
    for (final (start, end, valid) in [
      (-calendarLimitMs, calendarLimitMs, true),
      (-day, 0, true),
      (0, day, true),
      (-1, day, false),
      (-day, day - 1, false),
      (day, day, false),
      (day, 0, false),
      (-calendarLimitMs - day, 0, false),
      (0, calendarLimitMs + day, false),
    ]) {
      final create = CalendarAction.create('#dev', 'new', (
        title: 'Holiday',
        description: null,
        allDay: true,
        startMs: start,
        endMs: end,
      ));
      expect(create.allowed([]), valid);
    }
  });

  test('unreadable dates leave chat and other occurrences readable', () {
    for (final bad in [
      {...dates}..remove('all_day'),
      {...dates, 'all_day': null},
      {...dates, 'all_day': 'true'},
      {...dates, 'start_date_ms': -1},
      {...dates, 'end_date_ms': -day},
      {...dates, 'start_ms': -day},
      {...timed, 'all_day': true},
    ]) {
      final snapshot = calendar(1, [bad, invitation]);
      expect(snapshot.chats.map((c) => c.id), ['#dev', '#work']);
      expect(snapshot.calendarError, 'invalid_calendar');
      expect(snapshot.calendar!.single.toJson(), invitation);
    }
  });
}
