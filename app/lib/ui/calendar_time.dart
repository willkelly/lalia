/// Timed events carry instants; all-day events carry civil dates.
/// A local wall clock can skip a time
/// or show it twice, so check the components and the offset before use.
library;

import '../core/calendar.dart';
import '../core/protocol.dart' show Row;

/// Milliseconds east of UTC at the supplied instant. The lookup is the
/// only part of civil time conversion that depends on the viewer.
typedef CalendarOffset = int Function(int utcMs);

int deviceOffset(int utcMs) =>
    DateTime.fromMillisecondsSinceEpoch(utcMs).timeZoneOffset.inMilliseconds;

int utcOffset(int utcMs) => 0;

DateTime? transcriptTime(int? ms, CalendarOffset offset) =>
    ms == null || ms < -calendarLimitMs || ms > calendarLimitMs
    ? null
    : calendarWall(ms, offset);

/// Compare civil components at each instant, never elapsed 24-hour periods.
String? transcriptDivider(
  int? previous,
  int? current,
  CalendarOffset offset, {
  int? now,
}) {
  final day = transcriptTime(current, offset);
  if (day == null) return null;
  final before = transcriptTime(previous, offset);
  if (before != null &&
      before.year == day.year &&
      before.month == day.month &&
      before.day == day.day) {
    return null;
  }
  return _dayLabel(day, transcriptTime(now, offset));
}

/// The day line above [rows] at [i]. A deleted or damaged message keeps
/// its place and so its time. After any other gap the day starts anew.
String? dayAbove(List<Row> rows, int i, CalendarOffset offset, {int? now}) {
  int? stamp(Row row) => switch (row.gap) {
    null || 'deleted' || 'damaged' => row.ts,
    _ => null,
  };
  return transcriptDivider(
    i == 0 || rows[i].directGap != null ? null : stamp(rows[i - 1]),
    stamp(rows[i]),
    offset,
    now: now,
  );
}

const _months = [
  'January',
  'February',
  'March',
  'April',
  'May',
  'June',
  'July',
  'August',
  'September',
  'October',
  'November',
  'December',
];

String _dayLabel(DateTime day, DateTime? today, {bool compact = false}) {
  const weekdays = [
    'Monday',
    'Tuesday',
    'Wednesday',
    'Thursday',
    'Friday',
    'Saturday',
    'Sunday',
  ];
  final month = _months[day.month - 1];
  final weekday = weekdays[day.weekday - 1];
  if (today != null) {
    final days = DateTime.utc(
      today.year,
      today.month,
      today.day,
    ).difference(DateTime.utc(day.year, day.month, day.day)).inDays;
    if (days == 0 || days == 1 || compact && days == -1) {
      final label = switch (days) {
        0 => 'Today',
        1 => 'Yesterday',
        _ => 'Tomorrow',
      };
      return '$label, ${day.day} ${month.substring(0, 3)}';
    }
  }
  if (!compact) return '$weekday, ${day.day} $month ${day.year}';
  final year = day.year == today?.year ? '' : ' ${day.year}';
  return '${weekday.substring(0, 3)}, ${day.day} ${month.substring(0, 3)}$year';
}

/// The day of [ms] in few characters.
String shortDay(int ms, CalendarOffset offset, {required int now}) => _dayLabel(
  calendarWall(ms, offset),
  calendarWall(now, offset),
  compact: true,
);

/// As in "March 2021".
String monthOf(int ms, CalendarOffset offset) {
  return _month(calendarWall(ms, offset));
}

String _month(DateTime day) => '${_months[day.month - 1]} ${day.year}';

String shortClock(DateTime time) => '${_two(time.hour)}:${_two(time.minute)}';

/// The label and the first instant at which the label will be different.
({String label, int until}) relativeTime(int ms, int now) {
  final seconds = ms ~/ 1000 - (now / 1000).floor();
  if (seconds == 0) return (label: 'now', until: ms + 1000);
  final (unit, size) = switch (seconds.abs()) {
    >= 86400 => ('day', 86400),
    >= 3600 => ('hour', 3600),
    >= 60 => ('minute', 60),
    _ => ('second', 1),
  };
  final count = seconds.abs() ~/ size;
  final span = '$count $unit${count == 1 ? '' : 's'}';
  return seconds < 0
      ? (label: '$span ago', until: ms + (count + 1) * size * 1000)
      : (label: 'in $span', until: ms - (count * size - 1) * 1000);
}

/// Discord's time signs, in the same civil time and language as the log.
String messageTime(int ms, String style, CalendarOffset offset, int now) {
  if (style == 'R') return relativeTime(ms, now).label;
  final day = calendarWall(ms, offset);
  final time = shortClock(day);
  final date = '${day.day} ${_month(day)}';
  return switch (style) {
    't' => time,
    'T' => '$time:${_two(day.second)}',
    'd' => eventDate(day),
    'D' => date,
    'F' => '${_dayLabel(day, null)} $time',
    _ => '$date $time',
  };
}

/// How long the local day still lasts. Where midnight is skipped or comes
/// twice this can end too early or too late by the change of the clock, but
/// it is never zero, so whoever waits for it can simply ask again.
Duration restOfDay(int now, CalendarOffset offset) {
  final today = calendarWall(now, offset);
  final next = DateTime.utc(today.year, today.month, today.day + 1);
  final guess = next.millisecondsSinceEpoch - offset(now);
  final rest = next.millisecondsSinceEpoch - offset(guess) - now;
  return Duration(milliseconds: rest < 1 ? 1000 : rest);
}

/// UTC DateTime used as a tuple of local components, never as an instant.
/// At the DateTime limits the shifted date may itself be out of range.
DateTime calendarWall(int ms, CalendarOffset offset) {
  final local = ms + offset(ms);
  return DateTime.fromMillisecondsSinceEpoch(
    local.abs() <= calendarLimitMs ? local : ms,
    isUtc: true,
  );
}

enum EventPhase { past, ongoing, future }

/// Compare a civil interval against the viewer's wall clock, not midnight
/// in the organizer's time zone. The wire end is exclusive in both modes.
EventPhase eventPhase(EventDetails event, int nowMs, CalendarOffset offset) {
  final at = event.allDay
      ? calendarWall(nowMs, offset).millisecondsSinceEpoch
      : nowMs;
  return at < event.startMs
      ? EventPhase.future
      : at < event.endMs
      ? EventPhase.ongoing
      : EventPhase.past;
}

String _two(int n) => n.toString().padLeft(2, '0');

String eventDate(DateTime t) =>
    '${t.year < 0 ? '-' : ''}${t.year.abs().toString().padLeft(4, '0')}'
    '-${_two(t.month)}-${_two(t.day)}';

String civilDate(int ms) => eventDate(calendarWall(ms, utcOffset));

String allDayLabel(EventDetails event) {
  final first = civilDate(event.startMs);
  final last = civilDate(event.endMs - 1);
  return first == last ? 'All day · $first' : 'All day · $first – $last';
}

String calendarDateLabel(DateTime day, DateTime today) =>
    _dayLabel(day, today, compact: true);

/// A wall clock may have zero, one or two instants. Probe both sides
/// of an offset transition, including a half-hour change.
List<int> calendarInstants(DateTime wall, CalendarOffset offset) {
  final at = wall.millisecondsSinceEpoch;
  const day = Duration.millisecondsPerDay;
  final candidates = <int>{};
  for (final probe in [at - day, at, at + day]) {
    final shift = offset(probe.clamp(-calendarLimitMs, calendarLimitMs));
    final instant = at - shift;
    if (instant.abs() <= calendarLimitMs && offset(instant) == shift) {
      candidates.add(instant);
    }
  }
  return candidates.toList()..sort();
}

String calendarClock(DateTime t, bool use24Hour) {
  final seconds = t.second == 0 && t.millisecond == 0
      ? ''
      : ':${_two(t.second)}${t.millisecond == 0 ? '' : '.${t.millisecond.toString().padLeft(3, '0')}'}';
  final hour = use24Hour ? _two(t.hour) : '${(t.hour + 11) % 12 + 1}';
  final period = use24Hour
      ? ''
      : t.hour < 12
      ? ' AM'
      : ' PM';
  return '$hour:${_two(t.minute)}$seconds$period';
}

/// An all-day end is exclusive. Timed events crossing an offset change
/// need both offsets, even when the two wall clocks look identical.
String eventRange(
  EventDetails event, {
  required DateTime today,
  required CalendarOffset offset,
  required bool use24Hour,
}) {
  final zone = event.allDay ? utcOffset : offset;
  final start = transcriptTime(event.startMs, zone);
  final end = transcriptTime(event.endMs - (event.allDay ? 1 : 0), zone);
  if (start == null || end == null) return 'Invalid time';
  String day(DateTime t) => calendarDateLabel(t, today);
  final sameDay = eventDate(start) == eventDate(end);
  if (event.allDay) {
    return '${sameDay ? day(start) : '${day(start)} – ${day(end)}'} · All day';
  }
  final changed = offset(event.startMs) != offset(event.endMs);
  String clock(DateTime t, int ms) {
    final at = calendarClock(t, use24Hour);
    return changed ? '$at ${calendarZone(offset(ms))}' : at;
  }

  final from = '${day(start)} · ${clock(start, event.startMs)}';
  final until = clock(end, event.endMs);
  return sameDay ? '$from – $until' : '$from – ${day(end)} · $until';
}

String calendarZone(int shift) {
  if (shift == 0) return 'UTC';
  final offset = Duration(milliseconds: shift);
  final minutes = offset.inMinutes.abs();
  return 'UTC${offset.isNegative ? '-' : '+'}${_two(minutes ~/ 60)}:${_two(minutes % 60)}';
}

String eventTime(
  int ms, {
  CalendarOffset offset = deviceOffset,
  bool use24Hour = true,
}) {
  if (ms < -calendarLimitMs || ms > calendarLimitMs) return 'Invalid time';
  final t = calendarWall(ms, offset);
  return '${eventDate(t)} ${calendarClock(t, use24Hour)} ${calendarZone(t.millisecondsSinceEpoch - ms)}';
}
