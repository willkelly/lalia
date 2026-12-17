import 'dart:convert';

import 'package:flutter_test/flutter_test.dart';
import 'package:hegeltest_flutter/hegeltest_flutter.dart';
import 'package:lalia/core/protocol.dart';
import 'package:lalia/ui/calendar_time.dart';
import 'package:lalia/ui/model.dart';

import 'support/calendar.dart';
import 'support/hegel.dart';

const _open = ShowCalendar(
  '#dev',
  time: (nowMs: 1800000000000, offset: utcOffset),
);

void main() {
  test('absent, empty, unavailable and extended calendars stay distinct', () {
    final extended = {
      ...event,
      'rsvp': 'tentative',
      'controls': ['forward'],
      'where': 'Outside',
      'handoff_errors': {
        'event': {'reason': 'later', 'revision': 1},
      },
    };
    for (final fields in [
      <String, Object?>{},
      {'calendar': []},
      {'calendar': null, 'calendar_error': 'storage'},
      {
        'calendar': [extended, invitation],
      },
    ]) {
      final json = {...Snapshot.empty.toJson(), ...fields};
      final snapshot = Snapshot.decode(
        jsonEncode({
          ...json,
          'seq': 2,
          'error': 'bad',
          'account': {
            'origin': 'https://test',
            'endpoint': 'a',
            'state': 'pending',
            'error': 'bad',
          },
        }),
      );
      expect(snapshot.settled.answer, isNull);
      expect(snapshot.settled.toJson()..remove('account'), {
        ...json,
        'seq': 2,
        'error': 'bad',
      });
      expect(snapshot.unprompted.toJson()..remove('account'), json);
    }
    final future = calendar(1, [extended]).calendar!.single;
    expect(future.rsvp, 'tentative');
    expect(future.allows('edit'), isFalse);
  });

  property('one bad event leaves chat and the other organizer actionable', (
    tc,
  ) {
    final key = tc.draw(sampled([...event.keys, 'handoff_errors']));
    final bad = {
      ...event,
      key: switch (key) {
        'handoff_errors' => [],
        'controls' => ['edit', 3],
        'revision' || 'start_ms' || 'end_ms' => '3',
        _ => 3,
      },
    };
    final json = {
      ...calendar(3, [invitation]).toJson(),
      'calendar': [
        bad,
        invitation,
        null,
        {...event}..remove('start_ms'),
      ],
    };
    final snapshot = Snapshot.decode(jsonEncode(json));
    expect(snapshot.toJson(), json);
    expect(snapshot.unprompted.toJson(), json);
    expect(snapshot.chats.map((c) => c.id), ['#dev', '#work']);
    expect(snapshot.error, isNull);
    expect(snapshot.unprompted.calendarError, 'invalid_calendar');
    expect(snapshot.calendar!.single.toJson(), invitation);
    var s = step(UiState(clientId: 't'), CoreSnapshot(snapshot)).state;
    s = step(s, _open).state;
    final view = s.dialog;
    if (view is! CalendarDialog) fail('No calendar');
    final reply = CalendarAction.rsvp(snapshot.calendar!.single, Rsvp.going);
    expect(step(s, Schedule(view, reply)).effects, hasLength(1));
    // A duplicate key, unlike a bad row on the other organizer's key,
    // makes this particular invitation ambiguous.
    s = step(
      s,
      CoreSnapshot(calendar(4, [event, invitation, invitation])),
    ).state;
    expect(s.core.calendar!.single.toJson(), event);
    expect(step(s, Schedule(view, reply)).effects, isEmpty);
    s = step(s, CoreSnapshot(calendar(5, [invitation]))).state;
    expect(s.core.calendarError, isNull);
    expect(step(s, Schedule(view, reply)).effects, hasLength(1));
  });

  test(
    'unsupported keys round-trip but cannot authorize or confirm writes',
    () {
      final known = CalendarRow.fromJson(event);
      final guest = CalendarRow.fromJson(invitation);
      for (final row in [known, guest]) {
        final marker = {
          'id': row.id,
          'chat': row.chat,
          'organizer': row.organizer,
          'revision': 1,
          'unsupported': true,
        };
        for (final wire in [
          marker,
          {...row.toJson(), ...marker},
        ]) {
          final snapshot = calendar(1, [wire]);
          expect(snapshot.calendarError, isNull);
          final opaque = snapshot.calendar!.single;
          expect(opaque.toJson(), wire);
          expect(opaque.mine, row.mine);
          expect(opaque.details, isNull);
          expect(opaque.controls, isEmpty);
          for (final op in row.controls) {
            expect(opaque.allows(op), isFalse);
            expect(row.currentFor(op, [opaque]), isFalse);
          }
        }
      }
      final create = CalendarAction.create(
        known.chat,
        known.id,
        known.details!,
      );
      final rows = calendar(1, [
        {...event, 'unsupported': true},
      ]).calendar!;
      expect(create.allowed(rows), isFalse);
      expect(create.saved(rows), isFalse);
      expect(
        CalendarAction.rsvp(guest, Rsvp.going).saved(
          calendar(1, [
            {...invitation, 'rsvp': 'going', 'unsupported': true},
          ]).calendar!,
        ),
        isFalse,
      );
    },
  );

  test('bad calendar envelopes do not invalidate a snapshot', () {
    for (final fields in [
      {'calendar': {}},
      {
        'calendar': [event, event],
      },
      {'calendar_error': []},
      {
        'calendar': [null, event],
        'calendar_error': null,
      },
    ]) {
      final json = {...calendar(2, null).toJson(), ...fields};
      final snap = Snapshot.fromJson(json);
      expect(snap.calendarError, 'invalid_calendar');
      expect(snap.rev, 2);
      expect(snap.toJson(), json);
      expect(
        Snapshot.decode(jsonEncode(snap.toJson())).calendarError,
        'invalid_calendar',
      );
    }
  });

  test('reply notices are optional and never travel in a local command', () {
    final old = CalendarRow.fromJson(event);
    final absent = {...event, 'rsvp_unsupported': true}..remove('rsvp');
    final unknown = CalendarRow.fromJson(absent);
    expect(unknown.toJson(), absent);
    expect(unknown.rsvp, isNull);
    expect(unknown.details, old.details);
    final moved = CalendarRow.fromJson({...event, 'title': 'Revised'}).details!;
    final edit = CalendarAction.edit(unknown, moved);
    expect(edit.allowed([unknown]), isTrue);
    expect(edit.toJson(), CalendarAction.edit(old, moved).toJson());

    final cached = {...invitation, 'rsvp': 'going'};
    final waiting = CalendarRow.fromJson({...cached, 'rsvp_waiting': true});
    final confirmed = CalendarRow.fromJson(cached);
    final reply = CalendarAction.rsvp(waiting, Rsvp.maybe);
    expect(reply.allowed([confirmed]), isTrue);
    expect(reply.toJson(), CalendarAction.rsvp(confirmed, Rsvp.maybe).toJson());
    final reset = CalendarRow.fromJson({...invitation, 'rsvp_reset': true});
    expect(reply.allowed([reset]), isFalse);
    expect(CalendarAction.rsvp(reset, Rsvp.going).allowed([reset]), isTrue);

    for (final key in ['rsvp_waiting', 'rsvp_reset', 'rsvp_unsupported']) {
      final unset = CalendarRow.fromJson({...cached, key: false});
      expect(reply.allowed([unset]), isTrue);
      final malformed = calendar(1, [
        event,
        {...cached, key: 'true'},
      ]);
      expect(malformed.calendarError, 'invalid_calendar');
      expect(malformed.calendar!.single.toJson(), event);
    }
  });

  property('a partial answer ends only the corresponding wait', (tc) {
    final saved = tc.draw(booleans());
    final first = calendar(1, [invitation]);
    var s = step(UiState(clientId: 't'), CoreSnapshot(first)).state;
    s = step(s, _open).state;
    final view = s.dialog;
    if (view is! CalendarDialog) fail('No calendar');
    final reply = CalendarAction.rsvp(first.calendar!.single, Rsvp.going);
    s = step(s, Schedule(view, reply)).state;
    final rows = [
      {...event, 'handoff_errors': []},
      {...invitation, 'rsvp': saved ? 'going' : 3},
    ];
    s = step(s, CoreSnapshot(calendar(2, rows, seq: 91))).state;
    expect(s.calendarRequest!.done, isFalse);
    expect(step(s, const CoreStopped('gone')).state.calendarRequest, isNull);
    s = step(s, CoreSnapshot(calendar(3, rows, seq: 1))).state;
    expect(s.calendarRequest!.done, isTrue);
    expect(s.calendarRequest!.error, saved ? null : 'unconfirmed');
    if (!saved) {
      expect(step(s, Schedule(view, reply)).effects, isEmpty);
    }
    expect(step(s, CalendarEdit(view)).state.agenda!.editing, isTrue);
  });

  test('only fresh evidence can resolve an unreadable calendar result', () {
    final first = calendar(1, [invitation]);
    var s = step(UiState(clientId: 't'), CoreSnapshot(first)).state;
    void fire(UiEvent event) => s = step(s, event).state;
    fire(_open);
    final view = s.dialog;
    if (view is! CalendarDialog) fail('No calendar');
    final reply = CalendarAction.rsvp(first.calendar!.single, Rsvp.going);
    fire(Schedule(view, reply));
    final saved = {...invitation, 'rsvp': 'going'};
    final receipt = CoreSnapshot(calendar(2, [saved], seq: 1));
    fire(CoreSnapshot(calendar(3, [])));
    fire(receipt);
    expect(s.calendarRequest!.error, 'unconfirmed');
    fire(receipt);
    expect(s.calendarRequest!.error, 'unconfirmed');
    fire(CoreSnapshot(calendar(5, [saved])));
    expect(s.calendarRequest!.done, isTrue);
    expect(s.calendarRequest!.error, isNull);
    expect(s.core.rev, 5);
  });

  test('New and Edit each resume just one draft in the active chat', () {
    final rows = calendar(1, [
      event,
      {...event, 'id': 'other'},
      {...event, 'chat': '#work'},
    ]);
    var s = step(UiState(clientId: 'local'), CoreSnapshot(rows)).state;
    void local(UiEvent input) {
      final result = step(s, input);
      expect(result.effects, isEmpty);
      s = result.state;
    }

    final drafts = <(String, String?), String>{};
    for (final chat in ['#dev', '#work', '#dev', '#work']) {
      local(SelectChat(chat));
      for (final row in [
        null,
        ...rows.calendar!.where((r) => r.chat == chat),
      ]) {
        local(ShowCalendar(chat, time: _open.time));
        final view = s.dialog;
        if (view is! CalendarDialog) fail('No calendar');
        for (final id in drafts.values) {
          if (s.calendarDrafts[id]?.chat == chat) continue;
          local(CalendarResume(view, id));
          expect(s.agenda!.editing, isFalse);
          local(CalendarSave(view, id));
        }
        local(CalendarEdit(view, row));
        final key = (chat, row?.id);
        final title = '$chat ${row?.id ?? 'new'}';
        if (drafts[key] case final id?) {
          expect(s.agenda!.draft, id);
          expect(s.agenda!.fields[CalendarField.title], title);
        } else {
          drafts[key] = s.agenda!.draft!;
          local(CalendarTyped(view, CalendarField.title, title));
        }
        for (final id in drafts.values.where((id) => id != drafts[key])) {
          local(CalendarSave(view, id));
        }
        local(const Escape());
        expect(s.calendarDrafts.keys, unorderedEquals(drafts.values));
      }
    }
  });

  test('a reused chat ID inherits neither parked nor open drafts', () {
    var s = UiState(clientId: 'local');
    void fire(UiEvent input) {
      final result = step(s, input);
      expect(result.effects, isEmpty);
      s = result.state;
    }

    CalendarDialog open(String chat) {
      fire(SelectChat(chat));
      fire(ShowCalendar(chat, time: _open.time));
      final view = s.dialog;
      if (view is! CalendarDialog) fail('No calendar for $chat');
      return view;
    }

    fire(CoreSnapshot(calendar(1, [event])));
    final work = open('#work');
    fire(CalendarEdit(work));
    fire(CalendarTyped(work, CalendarField.title, 'Keep this'));
    final dev = open('#dev');
    fire(CalendarEdit(dev));
    fire(CalendarTyped(dev, CalendarField.title, 'Private new event'));
    final parked = s.agenda!.draft!;
    fire(const Escape());
    final edit = open('#dev');
    fire(CalendarEdit(edit, s.core.calendar!.single));
    fire(CalendarTyped(edit, CalendarField.title, 'Private edit'));
    final active = s.agenda!.draft!;

    final removed = calendar(2, []);
    fire(
      CoreSnapshot(
        Snapshot.fromJson({
          ...removed.toJson(),
          'chats': [removed.chats.singleWhere((c) => c.id == '#work').toJson()],
        }),
      ),
    );
    expect(s.dialog, isNull);
    fire(CoreSnapshot(calendar(3, [event])));
    final replacement = open('#dev');
    for (final id in [parked, active]) {
      fire(CalendarResume(replacement, id));
      expect(s.agenda!.editing, isFalse);
      fire(CalendarSave(replacement, id));
    }
    fire(CalendarEdit(replacement));
    expect(s.agenda!.fields[CalendarField.title], isEmpty);
    fire(CalendarEdit(open('#work')));
    expect(s.agenda!.fields[CalendarField.title], 'Keep this');
  });

  property('uncertain writes belong to one organizer, occurrence and chat', (
    tc,
  ) {
    final failure = tc.draw(sampled(['reopen', 'unconfirmed']));
    final answer = tc.draw(sampled(Rsvp.values));
    final other = {...invitation, 'chat': '#work'};
    final rows = [event, invitation, other];
    var s = UiState(clientId: 'test');
    List<Effect> fire(UiEvent input) {
      final result = step(s, input);
      s = result.state;
      return result.effects;
    }

    CalendarDialog open(ShowCalendar input) {
      fire(input);
      final view = s.dialog;
      if (view is! CalendarDialog) fail('Expected calendar');
      return view;
    }

    int send(UiEvent input) => fire(input).whereType<SendCommand>().single.seq;

    fire(CoreSnapshot(calendar(1, rows)));
    final view = open(_open);
    final local = s.core.calendar!.first;
    final remote = s.core.calendar![1];
    final reply = Schedule(view, CalendarAction.rsvp(remote, answer));
    final seq = send(reply);
    fire(CoreSnapshot(calendar(2, rows, seq: seq, error: failure)));
    expect(fire(reply), isEmpty);
    fire(CalendarEdit(view, local));
    fire(CalendarTyped(view, CalendarField.title, 'Moved'));
    final edit = send(CalendarSave(view, s.agenda!.draft!));
    fire(CoreSnapshot(calendar(3, rows, seq: edit, error: failure)));
    fire(CalendarDecide(view, CalendarChoice.back));
    expect(fire(reply), isEmpty);
    fire(CalendarCancel(view, local));
    expect(s.agenda!.cancelling, isNull);
    fire(const SelectChat('#work'));
    final work = open(ShowCalendar('#work', time: _open.time));
    final workReply = send(
      Schedule(work, CalendarAction.rsvp(s.core.calendar!.last, answer)),
    );
    fire(
      CoreSnapshot(
        calendar(4, [
          {...event, 'revision': 2, 'title': 'Moved', 'rsvp': null},
          {...invitation, 'rsvp': answer.name},
          {...other, 'rsvp': answer.name},
        ], seq: workReply),
      ),
    );
    expect(s.calendarRequests.values.where((r) => r.unresolved), isEmpty);
    fire(const SelectChat('#dev'));
    final back = open(_open);
    fire(CalendarEdit(back, s.core.calendar!.first));
    expect(s.agenda!.original?.revision, 2);
  });

  test(
    'a complete refresh permits retrying the original create, not a replay',
    () {
      var s = UiState(clientId: 'test');
      List<Effect> fire(UiEvent e) {
        final result = step(s, e);
        s = result.state;
        return result.effects;
      }

      fire(CoreSnapshot(calendar(1, [invitation])));
      fire(_open);
      final view = s.dialog;
      if (view is! CalendarDialog) fail('Expected calendar');
      fire(CalendarEdit(view));
      fire(CalendarTyped(view, CalendarField.title, 'Call'));
      final draft = s.agenda!.draft!;
      final save = CalendarSave(view, draft);
      final first = fire(save).whereType<SendCommand>().single;
      fire(CoreSnapshot(calendar(2, [invitation], seq: first.seq)));
      expect(fire(save), isEmpty);
      fire(const Escape());
      final refresh = fire(_open).whereType<SendCommand>().single;
      expect(refresh.command.op, 'snapshot');
      final next = s.dialog;
      if (next is! CalendarDialog) fail('Expected calendar');
      fire(CalendarEdit(next));
      expect(fire(CalendarSave(next, draft)), isEmpty);
      expect(
        fire(CoreSnapshot(calendar(3, [invitation], seq: refresh.seq))),
        isEmpty,
      );
      expect(fire(save), isEmpty, reason: 'superseded opening');
      final retry = fire(
        CalendarSave(next, draft),
      ).whereType<SendCommand>().single;
      expect(retry.command.toJson(), first.command.toJson());
      expect(retry.seq, isNot(first.seq));
      fire(const Escape());
      final details = s.calendarRequest!.action.details!;
      fire(
        CoreSnapshot(
          calendar(4, [
            {
              ...event,
              'id': draft,
              'title': 'Call',
              'description': null,
              'start_ms': details.startMs,
              'end_ms': details.endMs,
            },
            invitation,
          ], seq: retry.seq),
        ),
      );
      expect(s.calendarDrafts, isEmpty);
      expect(fire(_open), isEmpty);
    },
  );

  property('a replacement that overtakes a reply accepts a fresh answer', (tc) {
    final first = calendar(1, [invitation]);
    var s = step(UiState(clientId: 't'), CoreSnapshot(first)).state;
    void fire(UiEvent event) => s = step(s, event).state;
    fire(_open);
    final view = s.dialog;
    if (view is! CalendarDialog) fail('No calendar');
    final answer = tc.draw(sampled(Rsvp.values));
    final old = Schedule(
      view,
      CalendarAction.rsvp(first.calendar!.single, answer),
    );
    fire(old);
    final receipt = CoreSnapshot(calendar(2, [], seq: 1));
    final revision = tc.draw(integers(min: 2, max: 1000));
    final next = calendar(3, [
      {...invitation, 'revision': revision, 'rsvp_reset': true},
    ]);
    final late = tc.draw(booleans());
    if (!late) fire(receipt);
    fire(CoreSnapshot(next));
    if (late) fire(receipt);
    expect(s.calendarRequest?.error, 'stale_revision');
    expect(step(s, old).effects, isEmpty);
    final fresh = Schedule(
      view,
      CalendarAction.rsvp(next.calendar!.single, answer),
    );
    final sent = step(s, fresh).effects.whereType<SendCommand>().single;
    expect(sent.command.args['action'], containsPair('revision', revision));
  });

  test('strict wall clocks, explicit folds and full UTC bounds', () {
    for (final input in [
      '2023-02-29 00:00',
      '2024-12-31 24:00',
      '2026-03-01 16:60',
      '2024-12-01 00:00+24:00',
      '2024-12-01 00:00+01:60',
      '2024-11-03 01:30 PST',
      '2024-11-03 01:30:02.0001',
      '275760-09-13 00:00:00.001Z',
      '-271821-04-19 23:59Z',
    ]) {
      expect(parseEventTime(input), isNull, reason: input);
    }
    final early = parseEventTime('2024-11-03 01:30-04:00')!;
    final late = parseEventTime('2024-11-03 01:30-05:00')!;
    expect(late - early, 3600000);
    int eastern(int at) =>
        (at < DateTime.utc(2024, 3, 10, 7).millisecondsSinceEpoch ||
                at >= DateTime.utc(2024, 11, 3, 6).millisecondsSinceEpoch
            ? -5
            : -4) *
        3600000;
    expect(parseEventTime('2024-11-03 01:30', offset: eastern), isNull);
    expect(parseEventTime('2024-03-10 02:30', offset: eastern), isNull);
    expect(eventTime(early, offset: eastern), '2024-11-03 01:30 UTC-04:00');
    expect(eventTime(late, offset: eastern), '2024-11-03 01:30 UTC-05:00');
    for (final ms in [
      early,
      late,
      -8640000000000000,
      8640000000000000,
      -1,
      0,
    ]) {
      expect(
        parseEventTime(editableTime(ms, offset: eastern), offset: eastern),
        ms,
      );
    }
  });

  property('skipped and repeated times require an explicit offset', (tc) {
    final shift = tc.draw(sampled([30, 45, 60, 90, 120]));
    final base = tc.draw(integers(min: -44, max: 44)) * 15;
    final change = DateTime.utc(2026, 4, 1, 5).millisecondsSinceEpoch;
    final minute = tc.draw(integers(min: -1, max: shift));
    final wall = change + (base + minute) * 60000;
    final stamp = DateTime.fromMillisecondsSinceEpoch(
      wall,
      isUtc: true,
    ).toIso8601String().substring(0, 16);
    for (final forward in [false, true]) {
      int zone(int at) =>
          (base + ((at >= change) == forward ? shift : 0)) * 60000;
      final parsed = parseEventTime(stamp, offset: zone);
      if (minute >= 0 && minute < shift) {
        expect(parsed, isNull);
      } else {
        final extra = (minute < 0) == forward ? 0 : shift;
        expect(parsed, change + (minute - extra) * 60000);
      }
      for (final at in [wall - base * 60000, wall - (base + shift) * 60000]) {
        expect(
          parseEventTime(editableTime(at, offset: zone), offset: zone),
          at,
        );
      }
    }
  });

  property(
    'two viewers see the same interval and phase on different civil days',
    (tc) {
      final start = tc.draw(integers(min: -1440, max: 1440));
      final length = tc.draw(integers(min: 1, max: 4320));
      final end = start + length;
      final now = tc.draw(sampled([start - 1, start, end - 1, end, end + 1]));
      final snap = calendar(1, [
        {...event, 'start_ms': start * 60000, 'end_ms': end * 60000},
      ]);
      final initial = step(UiState(clientId: 'a'), CoreSnapshot(snap)).state;
      for (final minutes in [
        tc.draw(integers(min: -48, max: 0)) * 15,
        tc.draw(integers(min: 1, max: 56)) * 15,
      ]) {
        int zone(int _) => minutes * 60000;
        final state = step(
          initial,
          ShowCalendar('#dev', time: (nowMs: now * 60000, offset: zone)),
        ).state;
        final view = state.dialog;
        if (view is! CalendarDialog) fail('Expected a calendar');
        final agenda = state.agenda!;
        final suffix = minutes == 0
            ? ''
            : '${minutes < 0 ? '-' : '+'}${(minutes.abs() ~/ 60).toString().padLeft(2, '0')}:'
                  '${(minutes.abs() % 60).toString().padLeft(2, '0')}';
        for (final at in [start, end]) {
          final local = DateTime.utc(
            1970,
            1,
            1,
            0,
            at + minutes,
          ).toIso8601String().substring(0, 16).replaceFirst('T', ' ');
          expect(
            eventTime(at * 60000, offset: agenda.time.offset),
            '$local UTC$suffix',
          );
          expect(parseEventTime(local, offset: zone), at * 60000);
        }
        final expected = now >= end
            ? EventPhase.past
            : now >= start
            ? EventPhase.ongoing
            : EventPhase.future;
        final details = snap.calendar!.single.details!;
        expect(agenda.phase(details), expected);
        final midnight = now - (now + minutes) % 1440;
        expect(
          agenda.isToday(details),
          start < midnight + 1440 && end > midnight,
        );
        expect(agenda.events(snap), snap.calendar);
      }
    },
  );

  property('Today spans a 23 or 25 hour day while phase follows the instant', (
    tc,
  ) {
    const hour = Duration.millisecondsPerHour;
    for (final spring in [true, false]) {
      // Eastern midnight on each side of the 2024 clock change.
      final midnight =
          (spring ? DateTime.utc(2024, 3, 10, 5) : DateTime.utc(2024, 11, 3, 4))
              .millisecondsSinceEpoch;
      final tomorrow = midnight + (spring ? 23 : 25) * hour;
      final change = midnight + 2 * hour;
      int zone(int at) => ((at < change) == spring ? -5 : -4) * hour;
      final now = tc.draw(sampled([change - 1, change]));
      final start = tc.draw(
        sampled([
          midnight - hour,
          now - 1,
          now,
          now + 1,
          tomorrow - 1,
          tomorrow,
        ]),
      );
      final duration = tc.draw(sampled([1, hour, hour + 1]));
      final end = start + duration;
      final snap = calendar(1, [
        {...event, 'start_ms': start, 'end_ms': end},
      ]);
      final initial = step(UiState(clientId: 't'), CoreSnapshot(snap)).state;
      final s = step(
        initial,
        ShowCalendar('#dev', time: (nowMs: now, offset: zone)),
      ).state;
      final row = snap.calendar!.single;
      expect(
        s.agenda!.isToday(row.details!),
        start < tomorrow && end > midnight,
      );
      expect(
        s.agenda!.phase(row.details!),
        now < start
            ? EventPhase.future
            : now < end
            ? EventPhase.ongoing
            : EventPhase.past,
      );
      final next = step(
        s,
        const WindowFocusChanged(true),
        calendarTime: (nowMs: tomorrow, offset: zone),
      ).state;
      expect(next.agenda!.isToday(row.details!), end > tomorrow);
    }
  });

  property('offset clocks agree with ISO instants through an edit', (tc) {
    final ms = tc.draw(integers(min: -2208988800000, max: 4102444800000));
    final offset = tc.draw(integers(min: -48, max: 56)) * 15;
    final wall = DateTime.fromMillisecondsSinceEpoch(
      ms + offset * 60000,
      isUtc: true,
    );
    final stamp =
        '${wall.toIso8601String().split('Z').first}'
        '${offset < 0 ? '-' : '+'}${(offset.abs() ~/ 60).toString().padLeft(2, '0')}:'
        '${(offset.abs() % 60).toString().padLeft(2, '0')}';
    expect(parseEventTime(stamp), ms);
    expect(parseEventTime(editableTime(ms)), ms);
  });

  property('UTF-8 budgets, controls and intervals guard even a direct create', (
    tc,
  ) {
    final letters = tc.draw(integers(min: 126, max: 129));
    final lines = tc.draw(integers(min: 2046, max: 2049));
    final extra = tc.draw(
      sampled(['', '', '\n', '\t', '\u2067', '\u2028', '\r', '\ud800']),
    );
    final start = tc.draw(
      sampled([-8640000000000001, 0, 100, 8639999999999999]),
    );
    final duration = tc.draw(integers(min: -1, max: 3));
    final details = (
      title: '📅' * letters,
      description: '📅' * lines + extra,
      allDay: false,
      startMs: start,
      endMs: start + duration,
    );
    final expected =
        letters <= 128 &&
        ['', '\n', '\t'].contains(extra) &&
        lines * 4 + extra.length <= 8192 &&
        start >= -8640000000000000 &&
        duration > 0 &&
        start + duration <= 8640000000000000;
    expect(
      CalendarAction.create('#dev', 'fresh', details).allowed([]),
      expected,
    );
    for (final title in [' ', 'a\n', '\uFEFF', 'a\tb', '\u00ad']) {
      expect(
        CalendarAction.create('#dev', title, details).allowed([]),
        isFalse,
      );
    }
  });

  property('one Save validates the form and a refusal preserves the draft', (
    tc,
  ) {
    final minutes = tc.draw(integers(min: -48, max: 56)) * 15;
    final local = DateTime.utc(2030, 3, 15, 9, 30);
    int offset(int _) => minutes * 60000;
    final now = local.millisecondsSinceEpoch - offset(0);
    var s = UiState(clientId: 'one');
    void apply(UiEvent e) {
      final prior = jsonEncode(s.toJson());
      final next = step(s, e);
      expect(next.effects, isEmpty);
      expect(jsonEncode(s.toJson()), prior);
      s = next.state;
    }

    apply(CoreSnapshot(calendar(1, [])));
    apply(ShowCalendar('#dev', time: (nowMs: now, offset: offset)));
    final view = s.dialog;
    if (view is! CalendarDialog) fail('No calendar');
    apply(CalendarEdit(view));
    expect(s.agenda!.fields[CalendarField.start], '2030-03-15 10:00');
    expect(s.agenda!.fields[CalendarField.end], '2030-03-15 11:00');
    final ask = CalendarSave(view, s.agenda!.draft!);
    apply(ask);
    expect(s.agenda!.problem, isNotNull);
    final title = tc.draw(sampled(['Lunch', '🍣', 'A : B']));
    apply(CalendarTyped(view, CalendarField.title, title));
    final raw = {...s.agenda!.fields};
    final first = step(s, ask);
    s = first.state;
    final action = s.calendarRequest!.action;
    expect(action.details, (
      title: title,
      description: null,
      allDay: false,
      startMs: now + 1800000,
      endMs: now + 5400000,
    ));
    expect(s.agenda!.fields, raw);
    expect(step(s, ask).effects, isEmpty);
    final sent = first.effects.whereType<SendCommand>().single;
    apply(CoreSnapshot(calendar(2, [], seq: sent.seq, error: 'storage')));
    expect(s.agenda!.fields, raw);
    if (tc.draw(booleans())) {
      apply(CalendarDecide(view, CalendarChoice.back));
      apply(CalendarEdit(view));
      apply(CalendarTyped(view, CalendarField.title, 'Another draft'));
      expect(step(s, ask).effects, isEmpty);
      return;
    }
    final retry = step(s, ask).effects.whereType<SendCommand>().single;
    expect(retry.command.toJson(), sent.command.toJson());
    expect(retry.seq, isNot(sent.seq));
  });

  // A reference decision from a generated timeline, independent of wire
  // decode or UI predicates: only "unchanged" and unrelated updates leave
  // the action available. Give both organizers the very same ID.
  property('only a current authorized action sends one command', (tc) {
    final op = tc.draw(sampled(['edit', 'cancel', 'rsvp']));
    final response = tc.draw(sampled(Rsvp.values));
    final revision = tc.draw(integers(min: 1, max: 30000));
    final change = tc.draw(
      sampled([
        'unchanged',
        'unrelated',
        'unchanged',
        'old snapshot',
        'withdraw',
        'unsupported',
        'safe mode',
        'cancel',
        'replace',
        'answer',
        'remove',
        'move',
        'organizer',
        'role',
        'denied initially',
        'revision',
        'storage',
        'pair',
        'reopen',
        'back',
        'stopped',
      ]),
    );
    final guest = op == 'rsvp';
    final initial = {
      ...guest ? invitation : event,
      'revision': revision,
      'controls': [op],
    };
    final other = guest ? event : invitation;
    final shown = calendar(1, [
      {...initial, if (change == 'denied initially') 'controls': []},
      other,
    ]);
    var s = UiState(clientId: 'test');
    void apply(UiEvent e) => s = step(s, e).state;
    apply(CoreSnapshot(shown));
    apply(_open);
    final view = s.dialog;
    if (view is! CalendarDialog) fail('Calendar did not open');
    final before = shown.calendar!.first;
    final action = switch (op) {
      'cancel' => CalendarAction.cancel(before),
      'edit' => CalendarAction.edit(before, (
        title: 'New',
        description: null,
        allDay: false,
        startMs: 0,
        endMs: 1,
      )),
      _ => CalendarAction.rsvp(before, response),
    };
    if (!guest) expect(step(s, Schedule(view, action)).effects, isEmpty);
    if (op == 'edit') {
      apply(CalendarEdit(view, before));
      apply(CalendarTyped(view, CalendarField.title, 'New'));
      apply(CalendarTyped(view, CalendarField.description, ''));
      apply(CalendarTyped(view, CalendarField.start, '1970-01-01 00:00Z'));
      apply(CalendarTyped(view, CalendarField.end, '1970-01-01 00:00:00.001Z'));
    } else if (op == 'cancel') {
      apply(CalendarCancel(view, before));
    }
    final attempt = op == 'edit'
        ? CalendarSave(view, s.agenda!.draft ?? 'not-open')
        : Schedule(view, action);
    final updated = calendar(
      change == 'old snapshot' ? 1 : 2,
      [
        if (change != 'remove')
          {
            ...initial,
            if (change == 'withdraw') 'controls': ['other'],
            if (change == 'unsupported') 'unsupported': true,
            if (change == 'cancel') 'cancelled': true,
            if (change == 'replace') 'end_ms': 1800001800003,
            if (change == 'answer') 'rsvp': 'maybe',
            if (change == 'move') 'chat': '#work',
            if (change == 'organizer') 'organizer': 'c',
            if (change == 'role') 'mine': guest,
            if (change == 'revision' || change == 'old snapshot')
              'revision': revision + 1,
          },
        {...other, if (change == 'unrelated') 'revision': 42},
      ],
      storage: change == 'storage' ? 'storage' : null,
      remote: change == 'pair' ? 'c' : 'b',
    );
    apply(
      CoreSnapshot(
        change == 'safe mode'
            ? Snapshot.fromJson({...updated.toJson(), 'safe_mode': 'text_only'})
            : updated,
      ),
    );
    if (change == 'reopen') {
      apply(const Escape());
      apply(_open);
    }
    if (change == 'back') {
      apply(
        guest ? CalendarEdit(view) : CalendarDecide(view, CalendarChoice.back),
      );
    }
    if (change == 'stopped') apply(const CoreStopped('disconnected'));
    final next = step(s, attempt);
    if (!['unchanged', 'unrelated', 'old snapshot'].contains(change)) {
      expect(next.effects, isEmpty, reason: change);
      return;
    }
    final sent = next.effects.whereType<SendCommand>().single;
    expect(jsonDecode(sent.command.encode(sent.seq)), {
      'seq': 1,
      'op': 'calendar',
      'action': {
        'op': op,
        'chat': '#dev',
        'id': 'meet:α',
        'revision': revision,
        if (guest) 'response': response.name,
        if (op == 'edit') ...{'title': 'New', 'start_ms': 0, 'end_ms': 1},
      },
    });
    s = next.state;
    expect(step(s, attempt).effects, isEmpty);
    apply(CoreSnapshot(calendar(3, [initial, other], seq: 42)));
    expect(step(s, attempt).effects, isEmpty);
    apply(
      CoreSnapshot(
        calendar(4, [initial, other], seq: 1, error: 'stale_revision'),
      ),
    );
    expect(s.calendarRequest?.error, 'stale_revision');
    expect(s.lastError, isNull);
    expect(step(s, attempt).effects, isEmpty);
  }, testCases: 200);
}
