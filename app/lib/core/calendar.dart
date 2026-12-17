/// One occurrence in a chat (`doc/calendar.md`). Only the core assigns
/// revisions and decides what each person may do next.
library;

import 'dart:convert';

import 'setup.dart' show isEndpoint;

/// For all-day events, read the UTC date components of `startMs` and
/// `endMs` as civil dates, inclusive and exclusive respectively.
typedef EventDetails = ({
  String title,
  String? description,
  bool allDay,
  int startMs,
  int endMs,
});

const calendarLimitMs = 8640000000000000;

// Publication labels also exclude invisible breaks and direction controls.
final _control = RegExp(
  r'[\x00-\x08\x0b-\x1f\x7f-\x9f\u00ad\u061c\u200b\u200e\u200f'
  r'\u2028-\u202e\u2060\u2066-\u2069\ufeff]',
);

bool _badText(String text) =>
    _control.hasMatch(text) || utf8.decode(utf8.encode(text)) != text;

bool _badLabel(String text) =>
    text.trim().isEmpty ||
    text.contains('\n') ||
    text.contains('\t') ||
    utf8.encode(text).length > 512 ||
    _badText(text);

String? eventProblem(EventDetails details) {
  if (_badLabel(details.title)) {
    return 'Enter a title on one line, up to 512 UTF-8 bytes, without control characters.';
  }
  final description = details.description;
  if (description != null &&
      (utf8.encode(description).length > 8192 || _badText(description))) {
    return 'Use up to 8192 UTF-8 bytes for the description. Only tabs and line breaks are allowed as controls.';
  }
  return _intervalProblem(details);
}

String? _intervalProblem(EventDetails details) {
  if (details.startMs >= details.endMs) return 'End must be after start.';
  if (details.startMs < -calendarLimitMs || details.endMs > calendarLimitMs) {
    return 'Choose dates in range.';
  }
  if (details.allDay &&
      (details.startMs % Duration.millisecondsPerDay != 0 ||
          details.endMs % Duration.millisecondsPerDay != 0)) {
    return 'Choose whole dates for an all-day event.';
  }
  return null;
}

Map<String, Object?> _fields(EventDetails details) => {
  'title': details.title,
  'description': ?details.description,
  if (details.allDay) 'all_day': true,
  'start_ms': details.startMs,
  'end_ms': details.endMs,
};

enum Rsvp { going, maybe, declined }

/// Calendar is optional. An unreadable occurrence must not take chat (or
/// the other occurrences) down with it. An incomplete view is not evidence
/// that a key is free or a pending change went unsaved.
(List<CalendarRow>?, String?) decodeCalendar(
  Map<String, Object?> json, {
  String? networkChat,
}) {
  final notice = json['calendar_error'];
  String? error = notice is String? ? notice : 'invalid_calendar';
  final input = json['calendar'];
  if (input == null) return (null, error);
  if (input is! List<Object?>) return (null, error ?? 'invalid_calendar');
  // Preserve driver order. Only one current row per occurrence, and only
  // one occurrence per signed schedule (including disputed alternatives).
  final rows = <(String, String, String), CalendarRow?>{};
  final schedules = <String, (String, String, String)>{};
  for (final item in input) {
    if (item case {
      'chat': String chat,
      'organizer': String organizer,
      'id': String id,
    }) {
      final key = (chat, organizer, id);
      try {
        if (!rows.containsKey(key) &&
            (networkChat == null || chat == networkChat) &&
            item is Map<String, Object?>) {
          final row = CalendarRow.fromJson(
            item,
            local: networkChat == null && organizer == json['local_endpoint'],
            network: networkChat != null,
          );
          rows[key] = row;
          if (networkChat != null) {
            for (final version in [row, ...row.alternatives]) {
              final owner = schedules.putIfAbsent(
                version.scheduleId!,
                () => key,
              );
              if (owner != key) {
                rows[owner] = rows[key] = null;
                error ??= 'invalid_calendar';
              }
            }
          }
          continue;
        }
      } on FormatException {
        // A newer driver may have a different shape for this occurrence.
      }
      rows[key] = null;
    }
    error ??= 'invalid_calendar';
  }
  return (rows.values.nonNulls.toList(), error);
}

// An alternative is evidence of a conflict, never another invitation.
// Check the envelope before decoding the schedule to bound both size and depth.
List<CalendarRow> _alternatives(Map<String, Object?> row) {
  final items = row['alternatives'];
  if (items is! List<Object?> || items.length > 8) {
    throw const FormatException('Invalid calendar alternatives');
  }
  final schedules = {row['schedule_id']};
  final result = <CalendarRow>[];
  for (final item in items) {
    if (item
        case {
          'mine': bool mine,
          'cancelled': bool _,
          'revision': int revision,
          'controls': [],
          'attendees': [],
        }
        when item is Map<String, Object?> &&
            !item.containsKey('alternatives') &&
            !item.containsKey('alternatives_omitted') &&
            item['chat'] == row['chat'] &&
            item['organizer'] == row['organizer'] &&
            item['id'] == row['id'] &&
            mine == row['mine'] &&
            revision > 0 &&
            item['rsvp'] == null &&
            schedules.add(item['schedule_id'])) {
      final alternative = CalendarRow.fromJson(item, network: true);
      if (alternative.details case final details?
          when eventProblem(details) != null) {
        throw const FormatException('Invalid alternative schedule');
      }
      result.add(alternative);
    } else {
      throw const FormatException('Invalid calendar alternative');
    }
  }
  return List.unmodifiable(result);
}

class CalendarRow {
  CalendarRow._(
    this._json,
    this.chat,
    this.organizer,
    this.mine,
    this.id,
    this.revision,
    this.cancelled,
    this.controls,
    this.details,
    this.rsvp,
    this.handoffErrors, {
    required this.scheduleId,
    required this.attendees,
    required this.disputed,
    required this.alternatives,
    required this.alternativesOmitted,
    this.rsvpUnsupported = false,
    this.rsvpWaiting = false,
    this.rsvpReset = false,
  });

  // Preserve future fields, controls and answers when round-tripping.
  final Map<String, Object?> _json;
  final String chat;
  final String organizer;
  // Network organizers and attendees are stable accounts, not endpoints.
  // The signed schedule identifies the exact revision, including its fork.
  final String? scheduleId;
  final Map<String, Rsvp> attendees;
  final bool disputed;
  final List<CalendarRow> alternatives;
  final int alternativesOmitted;
  final bool mine;
  final String id;
  final int revision;
  final bool cancelled;
  final List<String> controls;

  /// An unsupported event reserves its key without a usable schedule.
  final EventDetails? details;
  String get title => switch (_json['title']) {
    final String text when text.trim().isNotEmpty => text,
    _ => id,
  };
  final String? rsvp;
  final bool rsvpUnsupported;
  final bool rsvpWaiting;
  final bool rsvpReset;
  final Map<String, Object?>? handoffErrors;

  (String, String, String) get key => (chat, organizer, id);

  factory CalendarRow.fromJson(
    Map<String, Object?> j, {
    bool local = false,
    bool network = false,
  }) {
    T field<T>(String key) {
      final value = j[key];
      if (value is T) return value;
      throw FormatException('calendar.$key is not $T');
    }

    bool flag(String key) => j.containsKey(key) && field<bool>(key);
    final organizer = field<String>('organizer');
    String? scheduleId;
    Map<String, Rsvp> attendees = const {};
    final disputed = network && flag('disputed');
    List<CalendarRow> alternatives = const [];
    var omitted = 0;
    if (network) {
      scheduleId = field<String>('schedule_id');
      if (!isEndpoint(organizer) || !isEndpoint(scheduleId)) {
        throw const FormatException('Invalid calendar identity');
      }
      final answers = <String, Rsvp>{};
      for (final item in field<List<Object?>>('attendees')) {
        if (item case {
          'account': String account,
          'response': String answer,
        } when isEndpoint(account) && !answers.containsKey(account)) {
          answers[account] = Rsvp.values.firstWhere(
            (r) => r.name == answer,
            orElse: () => throw const FormatException('Invalid response'),
          );
        } else {
          throw const FormatException('Invalid calendar attendee');
        }
      }
      attendees = Map.unmodifiable(answers);
      if (j.containsKey('alternatives')) alternatives = _alternatives(j);
      if (j.containsKey('alternatives_omitted')) {
        omitted = field<int>('alternatives_omitted');
      }
      if (omitted < 0 ||
          !disputed && (alternatives.isNotEmpty || omitted > 0)) {
        throw const FormatException('Invalid calendar dispute');
      }
    }
    if (flag('unsupported')) {
      return CalendarRow._(
        Map.unmodifiable(j),
        field<String>('chat'),
        organizer,
        field<bool?>('mine') ?? local,
        field<String>('id'),
        field<int>('revision'),
        field<bool?>('cancelled') ?? false,
        const [],
        null,
        null,
        field<Map<String, Object?>?>('handoff_errors'),
        scheduleId: scheduleId,
        attendees: attendees,
        disputed: disputed,
        alternatives: alternatives,
        alternativesOmitted: omitted,
        rsvpReset: flag('rsvp_reset'),
      );
    }
    final allDay = flag('all_day');
    if (j.containsKey(allDay ? 'start_ms' : 'start_date_ms') ||
        j.containsKey(allDay ? 'end_ms' : 'end_date_ms')) {
      throw const FormatException('Ambiguous calendar interval');
    }
    final details = (
      title: field<String>('title'),
      description: field<String?>('description'),
      allDay: allDay,
      startMs: field<int>(allDay ? 'start_date_ms' : 'start_ms'),
      endMs: field<int>(allDay ? 'end_date_ms' : 'end_ms'),
    );
    if (allDay && _intervalProblem(details) != null) {
      throw const FormatException('Invalid all-day dates');
    }
    final unknown = flag('rsvp_unsupported');
    final reset = flag('rsvp_reset');
    return CalendarRow._(
      Map.unmodifiable(j),
      field<String>('chat'),
      organizer,
      field<bool>('mine'),
      field<String>('id'),
      field<int>('revision'),
      field<bool>('cancelled'),
      List.unmodifiable([
        for (final op in field<List<Object?>>('controls'))
          if (op is String)
            op
          else
            throw const FormatException('Bad calendar control'),
      ]),
      details,
      unknown || reset ? null : field<String?>('rsvp'),
      field<Map<String, Object?>?>('handoff_errors'),
      scheduleId: scheduleId,
      attendees: attendees,
      disputed: disputed,
      alternatives: alternatives,
      alternativesOmitted: omitted,
      rsvpUnsupported: unknown,
      rsvpWaiting: flag('rsvp_waiting'),
      rsvpReset: reset,
    );
  }

  Map<String, Object?> toJson() => {..._json};

  Map<String, Object?>? get handoffFailure {
    final failure = handoffErrors?[mine ? 'event' : 'rsvp'];
    return failure is Map<String, Object?> && failure['revision'] == revision
        ? failure
        : null;
  }

  Iterable<CalendarRow> get _readableAlternatives =>
      alternatives.where((row) => row.details != null);

  bool get canResolve =>
      disputed &&
      _readableAlternatives.isNotEmpty &&
      (allows('edit') || allows('cancel'));

  bool allows(String op) =>
      details != null &&
      (!cancelled || op == 'cancel' && _readableAlternatives.isNotEmpty) &&
      revision > 0 &&
      controls.contains(op) &&
      !(op == 'rsvp' && handoffFailure?['reason'] == 'stale_revision') &&
      (mine
          ? op == 'edit' || op == 'cancel'
          : op == 'rsvp' && !rsvpUnsupported) &&
      !_badLabel(id) &&
      eventProblem(details!) == null;

  bool currentFor(String op, List<CalendarRow> rows) {
    if (!allows(op)) return false;
    final row = rows
        .where(
          (r) =>
              r.chat == chat &&
              r.id == id &&
              r.mine == mine &&
              (scheduleId == null || r.organizer == organizer),
        )
        .singleOrNull;
    return row != null &&
        row.key == key &&
        row.allows(op) &&
        row.scheduleId == scheduleId &&
        row.revision == revision &&
        row.cancelled == cancelled &&
        row.details == details &&
        row.rsvp == rsvp &&
        row.rsvpUnsupported == rsvpUnsupported &&
        row.rsvpReset == rsvpReset;
  }
}

/// Keep the row the user acted on, not just the arguments that travel.
/// In particular an answer can change without a new schedule revision.
class CalendarAction {
  const CalendarAction.create(this.chat, this.id, EventDetails schedule)
    : op = 'create',
      before = null,
      details = schedule,
      resolveShown = false,
      response = null;

  CalendarAction.edit(
    CalendarRow event,
    EventDetails details, {
    bool resolveShown = false,
  }) : this._('edit', event, details: details, resolveShown: resolveShown);

  CalendarAction.cancel(CalendarRow event, {bool resolveShown = false})
    : this._('cancel', event, resolveShown: resolveShown);

  CalendarAction.rsvp(CalendarRow event, Rsvp response)
    : this._('rsvp', event, response: response);

  CalendarAction._(
    this.op,
    CalendarRow event, {
    this.details,
    this.response,
    this.resolveShown = false,
  }) : chat = event.chat,
       id = event.id,
       before = event;

  final String op;
  final String chat;
  final String id;
  final CalendarRow? before;
  final EventDetails? details;
  final Rsvp? response;
  final bool resolveShown;

  // A refresh can add alternatives without changing the current schedule.
  // Use only readable rows shown in this draft or cancellation review.
  List<String>? get _resolves {
    if (!resolveShown || !before!.canResolve) return null;
    return [for (final row in before!._readableAlternatives) row.scheduleId!]
      ..sort();
  }

  Map<String, Object?> toJson() => {
    'op': op,
    'chat': chat,
    'id': id,
    'revision': ?before?.revision,
    'schedule_id': ?before?.scheduleId,
    if (details case final schedule?) ..._fields(schedule),
    'response': ?response?.name,
    'resolves': ?_resolves,
  };

  bool _matches(CalendarRow row) =>
      row.chat == chat &&
      row.id == id &&
      row.mine == (op != 'rsvp') &&
      (before == null || row.organizer == before!.organizer);

  bool allowed(List<CalendarRow> rows) {
    if (before?.cancelled == true && !resolveShown) return false;
    if (resolveShown && !before!.canResolve) return false;
    if (_badLabel(id) || details != null && eventProblem(details!) != null) {
      return false;
    }
    return before?.currentFor(op, rows) ?? !rows.any(_matches);
  }

  /// Does this view contain the exact result of the write?
  bool saved(List<CalendarRow> rows) {
    final row = rows.where(_matches).firstOrNull;
    if (row == null || row.details == null) return false;
    if (before?.scheduleId case final prior?
        when op != 'rsvp' && row.scheduleId == prior) {
      return false;
    }
    // Another device could have saved the same details without merging.
    if (_resolves case final ids?
        when row.alternatives.any((alt) => ids.contains(alt.scheduleId))) {
      return false;
    }
    return switch (op) {
      'rsvp' =>
        !row.cancelled &&
            row.scheduleId == before!.scheduleId &&
            row.revision == before!.revision &&
            row.rsvp == response!.name,
      'cancel' => row.cancelled && row.revision == before!.revision + 1,
      _ =>
        !row.cancelled &&
            row.revision == (before?.revision ?? 0) + 1 &&
            row.details == details,
    };
  }
}
