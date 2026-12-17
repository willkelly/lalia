/// Timed events carry instants; all-day events carry civil dates.
/// A local wall clock can skip a time
/// or show it twice, so check the components and the offset before use.
library;

import '../core/calendar.dart';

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
String? transcriptDivider(int? previous, int? current, CalendarOffset offset) {
  final day = transcriptTime(current, offset);
  if (day == null) return null;
  final before = transcriptTime(previous, offset);
  if (before != null &&
      before.year == day.year &&
      before.month == day.month &&
      before.day == day.day) {
    return null;
  }
  const weekdays = [
    'Monday',
    'Tuesday',
    'Wednesday',
    'Thursday',
    'Friday',
    'Saturday',
    'Sunday',
  ];
  const months = [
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
  return '${weekdays[day.weekday - 1]}, ${day.day} ${months[day.month - 1]} ${day.year}';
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

int? parseEventDate(String text) =>
    parseEventTime('${text.trim()} 00:00Z', offset: utcOffset);

String civilDate(int ms) => eventDate(calendarWall(ms, utcOffset));

String allDayLabel(EventDetails event) {
  final first = civilDate(event.startMs);
  final last = civilDate(event.endMs - 1);
  return first == last ? 'All day · $first' : 'All day · $first – $last';
}

String _wall(DateTime t, {bool use24Hour = true}) {
  final seconds = t.second == 0 && t.millisecond == 0
      ? ''
      : ':${_two(t.second)}${t.millisecond == 0 ? '' : '.${t.millisecond.toString().padLeft(3, '0')}'}';
  final hour = use24Hour ? _two(t.hour) : '${(t.hour + 11) % 12 + 1}';
  final period = use24Hour
      ? ''
      : t.hour < 12
      ? ' AM'
      : ' PM';
  return '${eventDate(t)} $hour:${_two(t.minute)}$seconds$period';
}

String _offset(Duration offset) {
  final minutes = offset.inMinutes.abs();
  return '${offset.isNegative ? '-' : '+'}${_two(minutes ~/ 60)}:${_two(minutes % 60)}';
}

String eventTime(
  int ms, {
  CalendarOffset offset = deviceOffset,
  bool use24Hour = true,
}) {
  if (ms < -calendarLimitMs || ms > calendarLimitMs) return 'Invalid time';
  final t = calendarWall(ms, offset);
  final shift = Duration(milliseconds: t.millisecondsSinceEpoch - ms);
  return '${_wall(t, use24Hour: use24Hour)} UTC${shift == Duration.zero ? '' : _offset(shift)}';
}

/// Keep even the second occurrence of a repeated hour and all the
/// milliseconds when someone edits only the title.
String editableTime(int ms, {CalendarOffset offset = deviceOffset}) {
  final t = calendarWall(ms, offset);
  final local = _wall(t);
  return parseEventTime(local, offset: offset) == ms
      ? local
      : '${_wall(calendarWall(ms, utcOffset))}Z';
}

final _stamp = RegExp(
  r'^(-?\d{4,6})-(\d\d)-(\d\d)[T ](\d\d):(\d\d)'
  r'(?::(\d\d)(?:\.(\d{1,3}))?)?(?: ?(Z|([+-])(\d\d):(\d\d)))?$',
  caseSensitive: false,
);

/// The written date is exclusive when the typed end is exactly midnight,
/// including with an explicit offset. Do not convert it to the device zone.
bool endsAtMidnight(String text) {
  final match = _stamp.firstMatch(text.trim());
  return match != null &&
      [4, 5, 6, 7].every((i) => int.parse(match[i] ?? '0') == 0);
}

int? parseEventTime(String text, {CalendarOffset offset = deviceOffset}) {
  final match = _stamp.firstMatch(text.trim());
  if (match == null) return null;
  int part(int i) => int.parse(match[i] ?? '0');
  final year = part(1);
  final month = part(2);
  final day = part(3);
  final hour = part(4);
  final minute = part(5);
  final second = part(6);
  final ms = int.parse((match[7] ?? '').padRight(3, '0'));
  if (year < -271821 ||
      year > 275760 ||
      hour > 23 ||
      minute > 59 ||
      second > 59 ||
      part(10) > 23 ||
      part(11) > 59) {
    return null;
  }
  bool same(DateTime t) =>
      t.year == year &&
      t.month == month &&
      t.day == day &&
      t.hour == hour &&
      t.minute == minute &&
      t.second == second &&
      t.millisecond == ms;
  try {
    final wall = DateTime.utc(year, month, day, hour, minute, second, ms);
    if (!same(wall)) return null;
    final at = wall.millisecondsSinceEpoch;
    if (match[8] != null) {
      final shift = Duration(hours: part(10), minutes: part(11)).inMilliseconds;
      final instant = match[9] == '-' ? at + shift : at - shift;
      return instant.abs() <= calendarLimitMs ? instant : null;
    }
    // Each local clock reading must have exactly one inverse. Sample
    // either side of a possible transition, including half-hour shifts.
    const dayMs = Duration.millisecondsPerDay;
    final candidates = <int>{};
    for (final probe in [at - dayMs, at, at + dayMs]) {
      final shift = offset(probe.clamp(-calendarLimitMs, calendarLimitMs));
      final instant = at - shift;
      if (instant.abs() <= calendarLimitMs && offset(instant) == shift) {
        candidates.add(instant);
      }
    }
    return candidates.length == 1 ? candidates.single : null;
  } on ArgumentError {
    return null;
  }
}
