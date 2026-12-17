part of 'model.dart';

typedef CalendarMoment = ({int nowMs, CalendarOffset offset});

// Null denotes the local organizer, including a create before its first
// snapshot. Different accounts may invite us with the same client ID.
typedef CalendarRequestKey = (String, String?, String);

extension on CalendarRow {
  CalendarRequestKey get requestKey => (chat, mine ? null : organizer, id);
}

enum CalendarField { title, start, end, description }

enum CalendarChoice { toggleAllDay, back }

void _sendCalendar(
  UiState s,
  List<Effect> effects,
  CalendarAction action, {
  String? draft,
}) {
  final request = CalendarRequest(action, s.nextSeq, draft: draft);
  s.calendarRequests.removeWhere(
    (key, r) => key == request.key || r.action.chat == action.chat && !r.retain,
  );
  s.calendarRequests[request.key] = request;
  _send(s, effects, Command.calendar(action));
}

void _refreshCalendar(UiState s, String chat, List<Effect> effects) {
  var refresh = false;
  s.calendarRequests.updateAll((_, r) {
    if (r.action.chat != chat || r.done && r.error != 'unconfirmed') return r;
    refresh = true;
    return CalendarRequest(
      r.action,
      s.nextSeq,
      draft: r.draft,
      status: CalendarStatus.refreshing,
    );
  });
  if (refresh) _send(s, effects, const Command.snapshot());
}

// Check every uncertain occurrence against the newest installed view,
// including when that view answers a command for another conversation.
bool _calendarSnapshot(UiState s, Snapshot snap, {required bool late}) {
  var answered = false;
  final rows = s.core.calendarUsable ? s.core.calendar! : const <CalendarRow>[];
  s.calendarRequests.updateAll((_, r) {
    if (!r.unresolved) return r;
    final receipt = !r.done && snap.seq == r.seq;
    if (!receipt && (late || !r.done)) return r;
    final action = r.action;
    final saved = action.saved(rows);
    final before = action.before;
    final replaced = rows.any(
      (row) => before == null
          ? row.mine && row.chat == action.chat && row.id == action.id
          : row.key == before.key &&
                (row.revision > before.revision ||
                    row.scheduleId != before.scheduleId),
    );
    if (!receipt && !saved && !replaced) return r;
    if (receipt && s.agenda?.chat == action.chat) answered = true;

    // A failed or partial read cannot establish absence. Only a successful
    // explicit refresh of a complete view can release an unchanged target.
    final refreshed =
        r.refreshing &&
        !late &&
        snap.error == null &&
        s.core.calendarUsable &&
        s.core.calendarError == null &&
        action.allowed(rows);
    final refusal = receipt && !r.refreshing
        ? snap.errorKind ?? snap.error
        : null;
    final error = switch ((refusal, saved, replaced, refreshed)) {
      (final reason?, _, _, _) => reason,
      (_, true, _, _) => null,
      (_, _, true, _) => before == null ? 'conflict' : 'stale_revision',
      (_, _, _, true) => 'not_saved',
      _ => 'unconfirmed',
    };
    if (error == null && r.draft != null) {
      if (s.agenda?.draft == r.draft) s.agenda = s.agenda!._list;
      s.calendarDrafts.remove(r.draft);
    }
    return CalendarRequest(
      action,
      r.seq,
      draft: r.draft,
      error: error,
      status: CalendarStatus.done,
    );
  });
  return answered;
}

/// Every callback names an opening of the calendar. A new opening, even
/// for the same chat, must never receive an old callback.
sealed class CalendarInput extends UiEvent {
  const CalendarInput(this.view);
  final CalendarDialog view;
}

class CalendarEdit extends CalendarInput {
  const CalendarEdit(super.view, [this.row]);
  final CalendarRow? row;
}

class CalendarResume extends CalendarInput {
  const CalendarResume(super.view, this.draft);
  final String draft;
}

class CalendarUseLatest extends CalendarInput {
  const CalendarUseLatest(super.view, this.draft, this.row);
  final String draft;
  final CalendarRow row;
}

class CalendarResolve extends CalendarInput {
  const CalendarResolve(super.view, this.draft, this.selected);
  final String draft;
  final bool selected;
}

class CalendarResolveCancel extends CalendarInput {
  const CalendarResolveCancel(super.view, this.row, this.selected);
  final CalendarRow row;
  final bool selected;
}

class CalendarTyped extends CalendarInput {
  const CalendarTyped(super.view, this.field, this.text);
  final CalendarField field;
  final String text;
}

class CalendarDecide extends CalendarInput {
  const CalendarDecide(super.view, this.choice);
  final CalendarChoice choice;
}

class CalendarCancel extends CalendarInput {
  const CalendarCancel(super.view, this.row);
  final CalendarRow row;
}

class CalendarExpand extends CalendarInput {
  const CalendarExpand(super.view, this.row);
  final CalendarRow row;
}

/// One chat's agenda and the draft as typed, including invalid dates
/// and explicit offsets. A draft has one ID across failed save attempts.
class CalendarAgenda {
  CalendarAgenda(this.chat, this.time);

  final String chat;
  CalendarMoment time;
  (String, String, String)? expanded;

  final fields = <CalendarField, String>{};
  bool allDay = false;
  // Preserve the exact typed clock and offset across an accidental toggle.
  (String, String)? _timed;
  CalendarRow? original;
  bool resolveShown = false;
  String? draft;
  bool dirty = false;
  CalendarRow? cancelling;
  String? problem;

  bool get editing => draft != null;
  CalendarRequest? request(UiState s) {
    if (!editing) return null;
    final r = s.calendarRequests[(chat, null, original?.id ?? draft!)];
    return r?.draft == draft ? r : null;
  }

  DateTime get today => calendarWall(time.nowMs, time.offset);
  EventPhase phase(EventDetails event) =>
      eventPhase(event, time.nowMs, time.offset);

  CalendarAgenda copy() => CalendarAgenda(chat, time)
    ..expanded = expanded
    ..fields.addAll(fields)
    ..allDay = allDay
    .._timed = _timed
    ..original = original
    ..resolveShown = resolveShown
    ..draft = draft
    ..dirty = dirty
    ..cancelling = cancelling
    ..problem = problem;

  Map<String, Object?> toJson() => {
    'chat': chat,
    'nowMs': time.nowMs,
    if (expanded case final key?) 'expanded': [key.$1, key.$2, key.$3],
    'fields': {for (final entry in fields.entries) entry.key.name: entry.value},
    'allDay': allDay,
    if (_timed case final times?) 'times': [times.$1, times.$2],
    'original': ?original?.toJson(),
    if (resolveShown) 'resolveShown': true,
    'draft': ?draft,
    if (dirty) 'dirty': true,
    'cancelling': ?cancelling?.toJson(),
    'problem': ?problem,
  };

  bool isToday(EventDetails event) {
    final start = event.startMs;
    final end = event.endMs;
    if (start < -calendarLimitMs || end > calendarLimitMs || start >= end) {
      return false;
    }
    final now = today;
    final date = DateTime.utc(now.year, now.month, now.day);
    if (event.allDay) {
      final day = date.millisecondsSinceEpoch;
      return start <= day && day < end;
    }
    final first = calendarWall(start, time.offset);
    final last = calendarWall(end - 1, time.offset);
    return first.millisecondsSinceEpoch - date.millisecondsSinceEpoch <
            Duration.millisecondsPerDay &&
        !last.isBefore(date);
  }

  List<CalendarRow> events(Snapshot core) {
    final rows = [
      for (final row in core.calendar ?? const <CalendarRow>[])
        if (row.chat == chat) row,
    ];
    if (!rows.any((r) => r.details?.allDay == true)) return rows;
    // The core orders by instant. Group by the viewer's date, retaining
    // that order within a day (including both sides of a repeated hour).
    int day(EventDetails event) {
      final start = event.startMs;
      if (event.allDay || start.abs() > calendarLimitMs) return start;
      final wall = calendarWall(start, time.offset).millisecondsSinceEpoch;
      return wall - wall % Duration.millisecondsPerDay;
    }

    // Keep unsupported rows in their original slots; no dates to infer.
    final dated =
        [
          for (final (index, row) in rows.indexed)
            if (row.details case final details?)
              (
                row: row,
                date: day(details),
                allDay: details.allDay,
                index: index,
              ),
        ]..sort((a, b) {
          if (a.date != b.date) return a.date.compareTo(b.date);
          if (a.allDay != b.allDay) return a.allDay ? -1 : 1;
          return a.index.compareTo(b.index);
        });
    var next = 0;
    return [
      for (final row in rows) row.details == null ? row : dated[next++].row,
    ];
  }

  CalendarAgenda get _list => CalendarAgenda(chat, time)..expanded = expanded;

  void _edit(UiState s, CalendarRow? row) {
    s.calendarRequests.removeWhere(
      (_, r) => r.action.chat == chat && !r.retain,
    );
    final details = row?.details;
    final now = calendarWall(time.nowMs, time.offset);
    final nextHour =
        time.nowMs +
        Duration.millisecondsPerHour -
        now.millisecondsSinceEpoch % Duration.millisecondsPerHour;
    original = row;
    draft = _newId(s);
    allDay = details?.allDay ?? false;
    fields.addAll({
      CalendarField.title: details?.title ?? '',
      CalendarField.description: details?.description ?? '',
      CalendarField.start: allDay
          ? civilDate(details!.startMs)
          : editableTime(details?.startMs ?? nextHour, offset: time.offset),
      CalendarField.end: allDay
          ? details!.endMs - details.startMs == Duration.millisecondsPerDay
                ? ''
                : civilDate(details.endMs - 1)
          : editableTime(
              details?.endMs ?? nextHour + Duration.millisecondsPerHour,
              offset: time.offset,
            ),
    });
  }

  void _toggleAllDay() {
    final start = fields[CalendarField.start]!;
    final end = fields[CalendarField.end]!;
    String date(String value) => value.trim().split(RegExp('[ Tt]')).first;
    (String, String) dates(String from, String to) {
      final first = date(from);
      final endDate = date(to);
      // A timed end at midnight already excludes that date.
      final midnight = parseEventDate(endDate);
      final last =
          midnight != null &&
              midnight > -calendarLimitMs &&
              endDate != first &&
              endsAtMidnight(to)
          ? civilDate(midnight - 1)
          : endDate;
      return (first, last == first ? '' : last);
    }

    final timed = _timed;
    if (!allDay) {
      final (first, last) = dates(start, end);
      fields[CalendarField.start] = first;
      fields[CalendarField.end] = last;
    } else if (timed != null && (start, end) == dates(timed.$1, timed.$2)) {
      // A blank last day can also come from an unfinished timed interval.
      fields[CalendarField.start] = timed.$1;
      fields[CalendarField.end] = timed.$2;
    } else {
      String withTime(String day, String? old, String fallback) {
        if (old == null) return '$day $fallback';
        if (day == date(old)) return old;
        final split = old.trim().indexOf(RegExp('[ Tt]'));
        return split < 0
            ? '$day $fallback'
            : '$day${old.trim().substring(split)}';
      }

      var until = end.trim().isEmpty ? start : end;
      if (timed != null && endsAtMidnight(timed.$2)) {
        if (parseEventDate(until) case final day?) {
          if (day > calendarLimitMs - Duration.millisecondsPerDay) {
            problem = 'Choose a last day with room for the following midnight.';
            return;
          }
          until = civilDate(day + Duration.millisecondsPerDay);
        }
      }
      fields[CalendarField.start] = withTime(start, timed?.$1, '09:00');
      fields[CalendarField.end] = withTime(until, timed?.$2, '10:00');
    }
    _timed = allDay ? null : (start, end);
    allDay = !allDay;
    problem = null;
  }

  CalendarAction? _prepare() {
    final from = fields[CalendarField.start]!;
    final to = fields[CalendarField.end]!;
    final start = allDay
        ? parseEventDate(from)
        : parseEventTime(from, offset: time.offset);
    final last = allDay
        ? parseEventDate(to.trim().isEmpty ? from : to)
        : parseEventTime(to, offset: time.offset);
    final end = allDay && last != null
        ? last + Duration.millisecondsPerDay
        : last;
    if (start == null || end == null) {
      problem = allDay
          ? 'Enter dates as YYYY-MM-DD.'
          : 'Check the ${start == null ? 'start' : 'end'} date and time. '
                'For a skipped or repeated local hour, give an explicit UTC offset.';
      return null;
    }
    if (allDay && end <= start) {
      problem = 'The last day cannot be before the start date.';
      return null;
    }
    final text = fields[CalendarField.description]!;
    final details = (
      title: fields[CalendarField.title]!,
      allDay: allDay,
      description: text.isEmpty && original?.details?.description != ''
          ? null
          : text,
      startMs: start,
      endMs: end,
    );
    problem = eventProblem(details);
    if (problem != null) return null;
    if (original case final event?) {
      if (!resolveShown && details == event.details) {
        problem = event.canResolve
            ? 'Change the event or select “Resolve shown alternatives” before saving.'
            : 'Change the event before saving.';
        return null;
      }
      return CalendarAction.edit(event, details, resolveShown: resolveShown);
    }
    return CalendarAction.create(chat, draft!, details);
  }

  void _apply(UiState s, CalendarInput input) {
    if (input is CalendarExpand && !editing && input.row.chat == chat) {
      expanded = expanded == input.row.key ? null : input.row.key;
      return;
    }
    if (input case CalendarDecide(choice: CalendarChoice.back)) {
      if (request(s) case final r? when editing && !r.retain) {
        s.calendarRequests.remove(r.key);
      }
      s.agenda = _list;
      return;
    }
    if (s.core.networkReadOnly != null) return;
    if (!editing) {
      final form = switch (input) {
        CalendarResume(:final draft) => s.calendarDrafts[draft],
        CalendarEdit(:final row) =>
          s.calendarDrafts.values
              .where((f) => f.chat == chat && f.original?.key == row?.key)
              .firstOrNull,
        _ => null,
      };
      if (form != null && form.chat == chat) {
        s.calendarDrafts.remove(form.draft);
        s.agenda = form.copy()..time = time;
        return;
      }
    }
    if (request(s)?.unresolved == true ||
        s.coreStopped != null ||
        !s.core.calendarUsable) {
      return;
    }
    switch (input) {
      case CalendarEdit(row: null) when !editing:
        s.agenda = _list.._edit(s, null);
      case CalendarUseLatest(:final row)
          when input.draft == draft && row.key == original?.key:
      case CalendarEdit(row: final row?) when !editing:
        if (row.chat == chat &&
            s.calendarCurrent(row) &&
            row.currentFor('edit', s.core.calendar!)) {
          s.agenda = _list.._edit(s, row);
        }
      case CalendarCancel(:final row) when !editing:
        // For a cancelled event only a resolution can be confirmed.
        final action = CalendarAction.cancel(row, resolveShown: row.cancelled);
        if (s.canSchedule(input.view, action)) {
          cancelling = row;
          resolveShown = false;
        }
      case CalendarResolveCancel(:final row, :final selected)
          when row == cancelling && row.canResolve:
        resolveShown = selected;
      case CalendarTyped(:final field, :final text) when editing:
        dirty = true;
        fields[field] = text;
        problem = null;
      case CalendarResolve(:final selected)
          when input.draft == draft && original?.canResolve == true:
        dirty = true;
        resolveShown = selected;
        problem = null;
      case CalendarDecide(choice: CalendarChoice.toggleAllDay) when editing:
        dirty = true;
        _toggleAllDay();
      default:
        break;
    }
  }
}
