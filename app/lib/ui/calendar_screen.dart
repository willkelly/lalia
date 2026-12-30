import 'package:flutter/material.dart' hide Row;
import 'package:flutter/material.dart' as m show Row;

import '../core/protocol.dart';
import 'calendar_time.dart';
import 'hint.dart';
import 'ident.dart';
import 'model.dart';
import 'pane.dart' show Glyph;
import 'sidebar.dart' show OffButton;
import 'store.dart';
import 'theme.dart';

const _heading = TextStyle(fontSize: 16, fontWeight: FontWeight.w600);
const _gap = SizedBox(height: Lalia.gap);
const _paused =
    'Safe mode is text only. You can draft events, but saving, cancelling and replying are paused.';

String _recovery(String code) => switch (code) {
  'invalid_command' ||
  'invalid_event' => 'Check the title, description and times.',
  'unknown_event' => 'This event is no longer available.',
  'conflict' =>
    'This event ID is in use. Check the calendar before creating a separate event.',
  'stale_revision' || 'invalid_reply' =>
    'This event changed. Check the latest invitation before replying or editing.',
  'unsupported' => 'Update needed to use this event.',
  'cancelled' || 'exhausted' =>
    'This event can no longer be changed. Create a new event instead.',
  'calendar_full' =>
    'You can only change existing events. Cancelling does not free space.',
  'wrong_peer' => 'Check the paired devices and allowed chats on both sides.',
  'not_allowed' => 'Check that you have permission to change this calendar.',
  'storage' || 'invalid_snapshot' =>
    'Check disk space, permissions and locks. Recover the saved calendar before reopening.',
  'invalid_calendar' =>
    'Some events could not be read. Check your core version to see missing events.',
  'reopen' =>
    'Could not confirm this change. Restart and check the saved event before trying again.',
  'not_saved' => 'The change was not found. Check the event and try again.',
  'unconfirmed' =>
    'Could not confirm this change. Reopen the calendar to refresh it.',
  _ => 'Check the calendar and connection before trying again.',
};

Widget _notice(BuildContext context, String text, {bool success = false}) =>
    Semantics(
      liveRegion: true,
      child: Text(
        text,
        style: TextStyle(
          color: success ? Look.of(context).accent : Look.of(context).warning,
        ),
      ),
    );

String _answer(String? response) => switch (response) {
  'going' => 'Going',
  'maybe' => 'Maybe',
  'declined' => 'Declined',
  null => 'No reply yet',
  _ => response,
};

String? _handoff(CalendarRow row) {
  final failure = row.handoffFailure;
  if (failure == null) return null;
  final reason = failure['reason'];
  final what = row.mine ? 'Event' : 'Reply ${failure['serial']}';
  final message =
      '$what saved here, delivery failed for revision ${row.revision}.';
  if (reason == 'stale_revision') {
    return 'The event changed. Your reply no longer counts. Wait for the latest invitation before replying again.';
  }
  if (reason == 'unsupported') {
    return '$message Update needed on the paired device.';
  }
  final next = switch (reason) {
    'rejected' => 'Check the paired devices, chat and event.',
    'deferred' => 'Ask your peer to check storage and reopen their profile.',
    _ => 'Check the connection.',
  };
  return '$message $next Reconnect to retry.';
}

class CalendarScreen extends StatelessWidget {
  const CalendarScreen({super.key, required this.store, required this.view});
  final Store store;
  final CalendarDialog view;

  UiState get state => store.state;
  CalendarAgenda get agenda => state.agenda!;
  String? get _readOnly => switch (state.core.networkReadOnly) {
    final reason? => 'Read-only: $reason',
    null => null,
  };
  void _decide(CalendarChoice choice) =>
      store.dispatch(CalendarDecide(view, choice));

  @override
  Widget build(BuildContext context) {
    final core = state.core;
    final unavailable = state.coreStopped != null
        ? 'The core stopped. Restart and check the saved calendar.'
        : !core.calendarUsable
        ? 'Calendar unavailable. ${_recovery(core.calendarError ?? 'storage')}'
        : null;
    if (agenda.editing) {
      return SingleChildScrollView(
        key: ValueKey(agenda.draft),
        child: _editor(context, unavailable ?? _readOnly),
      );
    }
    if (unavailable != null) {
      return SingleChildScrollView(child: _notice(context, unavailable));
    }
    return _agenda(context);
  }

  Widget _field(CalendarField field, String label, bool enabled) {
    final multiline = field == CalendarField.description;
    return TextFormField(
      key: ValueKey(field),
      initialValue: agenda.fields[field],
      readOnly: !enabled,
      autofocus: field == CalendarField.title,
      onChanged: (text) => store.dispatch(CalendarTyped(view, field, text)),
      minLines: multiline ? 2 : 1,
      maxLines: multiline ? 6 : 1,
      textInputAction: multiline
          ? TextInputAction.newline
          : TextInputAction.next,
      decoration: InputDecoration(labelText: label),
    );
  }

  Widget _when(
    BuildContext context,
    CalendarEdge field,
    String label,
    bool enabled,
  ) {
    final form = agenda;
    final draft = form.draft!;
    final at = form.wallTime(field);
    final choices = form.allDay
        ? const <int>[]
        : calendarInstants(at, form.time.offset);
    final use24Hour = MediaQuery.alwaysUse24HourFormatOf(context);
    void pick(DateTime wall, {int? instant}) {
      if (!context.mounted ||
          state.dialog != view ||
          state.agenda?.draft != draft ||
          agenda.allDay != form.allDay ||
          agenda.wallTime(field) != at ||
          agenda.instant(field) != form.instant(field)) {
        return;
      }
      store.dispatch(
        CalendarPicked(view, draft, field, wall, instant: instant),
      );
    }

    Future<void> date() async {
      final day = await showDatePicker(
        context: context,
        currentDate: form.today,
        initialDate: at.year < 1 || at.year > 9999 ? form.today : at,
        firstDate: DateTime(1),
        lastDate: DateTime(9999, 12, 31),
      );
      if (day == null || DateUtils.isSameDay(day, at)) return;
      pick(
        DateTime.utc(
          day.year,
          day.month,
          day.day,
          at.hour,
          at.minute,
          at.second,
          at.millisecond,
        ),
      );
    }

    Future<void> clock() async {
      final initial = TimeOfDay.fromDateTime(at);
      final time = await showTimePicker(context: context, initialTime: initial);
      if (time == null || time == initial) return;
      pick(DateTime.utc(at.year, at.month, at.day, time.hour, time.minute));
    }

    final dayLabel = calendarDateLabel(at, form.today);
    final timeLabel = calendarClock(at, use24Hour);
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Text(label, style: Look.of(context).detail),
        Wrap(
          spacing: 8,
          children: [
            OffButton(
              off: !enabled,
              label: '$label: $dayLabel',
              child: Hint(
                'Choose ${field.name} date',
                child: OutlinedButton.icon(
                  onPressed: enabled ? date : null,
                  icon: const Glyph(Icons.event_outlined, size: 16),
                  label: Text(dayLabel),
                ),
              ),
            ),
            if (!form.allDay)
              OffButton(
                off: !enabled,
                label: '$label: $timeLabel',
                child: Hint(
                  'Choose ${field.name} time',
                  child: OutlinedButton(
                    onPressed: enabled ? clock : null,
                    child: Text(timeLabel),
                  ),
                ),
              ),
          ],
        ),
        if (!form.allDay && choices.isEmpty)
          _notice(
            context,
            'This time is skipped by the clock change. Choose another time.',
          )
        else if (choices.length > 1)
          Wrap(
            spacing: 8,
            children: [
              for (final ms in choices)
                ChoiceChip(
                  label: Text(calendarZone(form.time.offset(ms))),
                  selected: ms == form.instant(field),
                  onSelected: enabled ? (_) => pick(at, instant: ms) : null,
                ),
            ],
          ),
        _gap,
      ],
    );
  }

  Widget _editor(BuildContext context, String? unavailable) {
    final draft = agenda.draft!;
    final request = agenda.request(state);
    final original = agenda.original;
    final enabled = unavailable == null && request?.unresolved != true;
    final changed =
        enabled &&
        original != null &&
        (!state.calendarCurrent(original) ||
            !original.currentFor('edit', state.core.calendar!));
    final latest = changed
        ? state.core.calendar!
              .where((row) => row.key == original.key)
              .singleOrNull
        : null;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        Text(
          agenda.original == null ? 'New event' : 'Edit event',
          style: _heading,
        ),
        _field(CalendarField.title, 'Title', enabled),
        _gap,
        CheckboxListTile(
          contentPadding: EdgeInsets.zero,
          title: const Text('All day'),
          value: agenda.allDay,
          onChanged: enabled
              ? (_) => _decide(CalendarChoice.toggleAllDay)
              : null,
        ),
        _when(context, CalendarEdge.start, 'Start', enabled),
        _when(
          context,
          CalendarEdge.end,
          agenda.allDay ? 'Last day' : 'End',
          enabled,
        ),
        _field(CalendarField.description, 'Description', enabled),
        _gap,
        if (state.core.textOnly) _notice(context, _paused),
        if (unavailable != null)
          _notice(context, unavailable)
        else if (changed) ...[
          _notice(
            context,
            'This event changed. Your draft has not been saved.',
          ),
          if (latest == null)
            _notice(context, 'The event is no longer available.')
          else ...[
            Text(
              state.calendarCurrent(latest)
                  ? 'Latest event'
                  : 'Last known event',
              style: _heading,
            ),
            _details(context, latest, showAll: true),
            if (state.calendarCurrent(latest) &&
                latest.currentFor('edit', state.core.calendar!)) ...[
              Text(
                'Choose “Use latest” to replace your draft with these values.',
                style: Look.of(context).detail,
              ),
              TextButton(
                onPressed: () =>
                    store.dispatch(CalendarUseLatest(view, draft, latest)),
                child: const Text('Use latest'),
              ),
            ] else if (request?.error == 'stale_revision')
              _notice(context, 'Waiting for the latest revision.'),
            ..._alternatives(context, latest, showAll: true),
          ],
        ] else ...[
          if (original != null && original.disputed)
            ..._resolution(
              context,
              original,
              enabled
                  ? (selected) =>
                        store.dispatch(CalendarResolve(view, draft, selected!))
                  : null,
            ),
          if (original?.scheduleId != null)
            _notice(context, 'Saving clears all replies.')
          else if (original?.rsvp != null || original?.rsvpUnsupported == true)
            _notice(context, 'Saving clears the guest’s reply.'),
          if (agenda.problem case final problem?)
            _notice(context, problem)
          else if (request?.error case final error?)
            _notice(context, _recovery(error)),
        ],
        Wrap(
          spacing: Lalia.gap,
          children: [
            if (enabled && !changed)
              FilledButton(
                onPressed: state.core.textOnly
                    ? null
                    : () => store.dispatch(CalendarSave(view, draft)),
                child: const Text('Save'),
              )
            else if (request?.done == false)
              _notice(
                context,
                request!.refreshing ? 'Refreshing calendar…' : 'Saving change…',
              ),
            TextButton(
              onPressed: () => _decide(CalendarChoice.back),
              child: const Text('Discard draft'),
            ),
          ],
        ),
      ],
    );
  }

  Widget _agenda(BuildContext context) {
    final events = agenda.events(state.core);
    late final editable = {
      for (final row in events)
        if (row.allows('edit') && state.calendarCurrent(row)) row.key,
    };
    final error = state.core.calendarError;
    final requests = state.calendarRequests.values.where(
      (r) => r.action.chat == view.chat,
    );
    bool inline(CalendarRequest r) =>
        events.any((e) => state.requestFor(e) == r);
    final header = Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        if (state.core.textOnly) _notice(context, _paused),
        if (_readOnly case final reason?) _notice(context, reason),
        if (error != null) _notice(context, _recovery(error)),
        for (final form in state.calendarDrafts.values)
          if (form.original case final row?
              when _readOnly == null &&
                  form.chat == view.chat &&
                  !editable.contains(row.key))
            TextButton(
              onPressed: () =>
                  store.dispatch(CalendarResume(view, form.draft!)),
              child: Text(
                'Resume draft · ${row.title}',
                maxLines: 2,
                overflow: TextOverflow.ellipsis,
              ),
            ),
        if (requests.any((r) => r.refreshing))
          _notice(context, 'Refreshing calendar…'),
        for (final request in requests.where((r) => !r.refreshing))
          if (!inline(request) && !request.done)
            _notice(
              context,
              '${request.action.details?.title ?? request.action.before!.title}: Saving change…',
            )
          else if (!inline(request) && request.error != null)
            _notice(
              context,
              '${request.action.details?.title ?? request.action.before!.title}: ${_recovery(request.error!)}',
            )
          else if (request.done &&
              request.error == null &&
              request.action.op != 'rsvp' &&
              request.action.saved(events))
            _notice(
              context,
              request.action.op == 'cancel'
                  ? 'Cancellation saved here.'
                  : 'Event saved here.',
              success: true,
            ),
        if (!state.core.online)
          Text(
            'Offline · saved changes sync when you reconnect.',
            style: Look.of(context).detail,
          ),
        if (events.isEmpty) const Text('No events in this chat yet.'),
      ],
    );
    return Column(
      mainAxisSize: MainAxisSize.min,
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        if (_readOnly == null)
          OutlinedButton.icon(
            autofocus: true,
            onPressed: () => store.dispatch(CalendarEdit(view)),
            icon: const Glyph(Icons.add, size: 18),
            label: const Text('New event'),
          ),
        Flexible(
          child: _EventList(
            agenda: agenda,
            events: events,
            header: header,
            card: _card,
          ),
        ),
      ],
    );
  }

  Widget _schedule(
    EventDetails event,
    bool expanded, {
    bool disputed = false,
  }) => Builder(
    builder: (context) {
      final use24Hour = MediaQuery.alwaysUse24HourFormatOf(context);
      String display(int ms) =>
          eventTime(ms, offset: agenda.time.offset, use24Hour: use24Hour);
      return Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          Text(
            event.title,
            style: _heading,
            maxLines: expanded ? null : 2,
            overflow: expanded ? null : TextOverflow.ellipsis,
          ),
          if (!expanded && !disputed)
            Text(
              eventRange(
                event,
                today: agenda.today,
                offset: agenda.time.offset,
                use24Hour: use24Hour,
              ),
              style: TextStyle(color: Look.of(context).accent, fontSize: 14),
            )
          else if (event.allDay)
            Text(allDayLabel(event))
          else
            Text(
              'Start: ${display(event.startMs)}\nEnd: ${display(event.endMs)}',
              style: Lalia.privateFonts ? Lalia.time : null,
            ),
          if (event.description case final text? when text.isNotEmpty)
            if (expanded)
              ConstrainedBox(
                constraints: const BoxConstraints(maxHeight: 220),
                child: SingleChildScrollView(
                  primary: false,
                  child: SelectableText(text),
                ),
              )
            else
              Text(text, maxLines: 3, overflow: TextOverflow.ellipsis),
        ],
      );
    },
  );

  List<Widget> _resolution(
    BuildContext context,
    CalendarRow row,
    ValueChanged<bool?>? onChanged,
  ) => [
    ..._alternatives(context, row, showAll: true),
    if (row.canResolve) ...[
      CheckboxListTile(
        contentPadding: EdgeInsets.zero,
        title: const Text('Resolve shown alternatives'),
        value: agenda.resolveShown,
        onChanged: onChanged,
      ),
      Text(
        'If selected, saving replaces only the readable alternatives shown here. '
        'Unshown alternatives and those marked “Update needed” remain disputed.',
        style: Look.of(context).detail,
      ),
    ],
  ];

  List<Widget> _alternatives(
    BuildContext context,
    CalendarRow row, {
    bool showAll = false,
  }) {
    final look = Look.of(context);
    final expanded = showAll || agenda.expanded == row.key;
    final omitted = row.alternativesOmitted;
    return [
      for (final alternative in row.alternatives) ...[
        const Divider(),
        _notice(
          context,
          'Disputed · Alternative · Revision ${alternative.revision} (read-only)',
        ),
        if (alternative.cancelled)
          _notice(context, 'Cancelled')
        else
          Text('Not cancelled', style: look.detail),
        if (alternative.details case final event?)
          _schedule(event, expanded, disputed: true)
        else ...[
          Text(alternative.title, style: _heading),
          _notice(context, 'Update needed'),
        ],
        if (expanded)
          Text('Schedule ID: ${alternative.scheduleId}', style: look.detail),
      ],
      if (omitted > 0)
        _notice(
          context,
          '$omitted more ${omitted == 1 ? 'alternative' : 'alternatives'} not shown.',
        ),
    ];
  }

  Widget _details(
    BuildContext context,
    CalendarRow row, {
    bool showAll = false,
  }) {
    final look = Look.of(context);
    final expanded = showAll || agenda.expanded == row.key;
    final event = row.details;
    final dispute = [
      if (row.disputed) ...[
        _notice(
          context,
          'Disputed · Current schedule · Revision ${row.revision}',
        ),
        if (expanded)
          Text('Schedule ID: ${row.scheduleId}', style: look.detail),
      ],
    ];
    final network = row.scheduleId != null;
    final localAccount =
        state.core.networkNames[state.core.localEndpoint]?.account;
    final organizer = Text(
      row.mine
          ? 'Organized by you'
          : network
          ? 'Invited by ${state.networkAccountName(row.organizer)}'
          : 'Invited by ${state.peerName(row.organizer)}',
      style: look.detail,
    );
    final reset = !row.mine && row.rsvpReset && !row.cancelled
        ? _notice(
            context,
            'The schedule changed. Your previous reply no longer counts. '
            '${row.allows('rsvp') ? 'Check the new schedule and reply again.' : 'Check the latest invitation before replying again.'}',
          )
        : null;
    if (event == null) {
      return Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          ...dispute,
          if (row.cancelled) _notice(context, 'Cancelled'),
          Text(row.title, style: _heading),
          organizer,
          _notice(context, 'Update needed'),
          ?reset,
        ],
      );
    }
    final status = switch (agenda.phase(event)) {
      EventPhase.past => 'Past',
      EventPhase.ongoing => 'In progress',
      EventPhase.future => null,
    };
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        ...dispute,
        if (row.cancelled)
          _notice(context, 'Cancelled')
        else if (status != null)
          Text(status, style: look.detail),
        _schedule(event, expanded, disputed: row.disputed),
        organizer,
        if (expanded) ...[
          if (!row.mine || network)
            Text('Organizer ID: ${row.organizer}', style: look.detail),
          Text(
            'Event ID: ${row.id} · Revision ${row.revision}',
            style: look.detail,
          ),
        ],
        if (reset != null)
          reset
        else if (row.rsvpUnsupported)
          _notice(
            context,
            row.mine
                ? 'Unknown reply · Update needed to read the guest’s answer.'
                : 'Unknown reply · Update needed to read your saved answer.',
          )
        else if ((row.mine
                ? !network
                : row.rsvp != null &&
                      (_readOnly != null || !row.allows('rsvp'))) &&
            !row.cancelled &&
            row.handoffFailure?['reason'] != 'stale_revision')
          Text('${row.mine ? 'Guest' : 'You'}: ${_answer(row.rsvp)}'),
        if (network && !row.cancelled) ...[
          if (row.mine && row.attendees.isEmpty) const Text('No replies yet'),
          for (final MapEntry(key: account, value: response)
              in row.attendees.entries)
            if (account != localAccount || row.mine) ...[
              Text(
                '${state.networkAccountName(account)}: ${_answer(response.name)}',
              ),
              if (expanded) Text('Account ID: $account', style: look.detail),
            ],
        ],
        if (row.rsvpWaiting)
          _notice(
            context,
            'Reply saved here. Waiting for the organizer to confirm the invitation before resending.',
          ),
        if (_handoff(row) case final warning?) _notice(context, warning),
      ],
    );
  }

  Widget _card(BuildContext context, CalendarRow row) {
    final look = Look.of(context);
    final request = state.requestFor(row);
    final current = state.calendarCurrent(row);
    final pending = agenda.cancelling;
    final action = pending != null && pending.key == row.key
        ? CalendarAction.cancel(
            pending,
            resolveShown: pending.cancelled || agenda.resolveShown,
          )
        : null;
    final expanded = agenda.expanded == row.key;
    final expandable = row.details != null || row.disputed;
    Widget button(String label, UiEvent input) {
      final press = current && (input is CalendarEdit || !state.core.textOnly)
          ? () => store.dispatch(input)
          : null;
      if (input is Schedule && input.action.response?.name == row.rsvp) {
        return OffButton(
          off: true,
          label: label,
          selected: true,
          child: FilledButton(
            style: FilledButton.styleFrom(
              disabledBackgroundColor: Look.of(context).accent,
              disabledForegroundColor: Colors.black,
            ),
            onPressed: null,
            child: Text(label),
          ),
        );
      }
      return OffButton(
        off: press == null,
        label: label,
        child: input is Schedule
            ? OutlinedButton(onPressed: press, child: Text(label))
            : TextButton(onPressed: press, child: Text(label)),
      );
    }

    return Semantics(
      key: ValueKey((row.key, row.revision, row.scheduleId, row.rsvp)),
      identifier: ident('event', row.chat, row.organizer, row.id),
      container: true,
      explicitChildNodes: true,
      child: Padding(
        padding: const EdgeInsets.only(top: Lalia.gap),
        child: Material(
          color: look.panelRaised,
          borderRadius: BorderRadius.circular(Lalia.radius),
          child: InkWell(
            borderRadius: BorderRadius.circular(Lalia.radius),
            onTap: expandable
                ? () => store.dispatch(CalendarExpand(view, row))
                : null,
            child: Padding(
              padding: const EdgeInsets.all(12),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.stretch,
                children: [
                  m.Row(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: [
                      Expanded(child: _details(context, row)),
                      if (expandable)
                        Hint(
                          expanded ? 'Show less' : 'Event details',
                          child: Glyph(
                            expanded ? Icons.expand_less : Icons.chevron_right,
                            size: 18,
                            color: look.soft,
                          ),
                        ),
                    ],
                  ),
                  if (request != null && !request.refreshing) ...[
                    if (!request.done)
                      _notice(
                        context,
                        request.action.op == 'rsvp'
                            ? 'Saving reply…'
                            : 'Saving change…',
                      )
                    else if (request.error case final error?)
                      _notice(context, _recovery(error))
                    else if (request.action.op == 'rsvp' &&
                        !row.rsvpWaiting &&
                        row.handoffFailure == null &&
                        request.action.saved([row]))
                      _notice(
                        context,
                        'Your reply was saved here.',
                        success: true,
                      ),
                  ],
                  if (pending != null &&
                      action != null &&
                      state.canSchedule(view, action)) ...[
                    if (pending.disputed)
                      ..._resolution(
                        context,
                        pending,
                        (selected) => store.dispatch(
                          CalendarResolveCancel(view, pending, selected!),
                        ),
                      ),
                    _notice(
                      context,
                      row.cancelled
                          ? 'This event will stay cancelled.'
                          : row.scheduleId == null
                          ? 'Cancellation is final and clears the guest’s reply.'
                          : 'Cancellation is final and clears all replies.',
                    ),
                    Wrap(
                      spacing: Lalia.gap,
                      children: [
                        FilledButton(
                          onPressed: row.cancelled && !agenda.resolveShown
                              ? null
                              : () => store.dispatch(Schedule(view, action)),
                          child: Text(
                            row.cancelled
                                ? 'Confirm resolution'
                                : 'Confirm cancellation',
                          ),
                        ),
                        button(
                          row.cancelled ? 'Back' : 'Keep event',
                          CalendarDecide(view, CalendarChoice.back),
                        ),
                      ],
                    ),
                  ] else if (row.details != null || row.disputed) ...[
                    Wrap(
                      spacing: Lalia.gap,
                      children: [
                        if (_readOnly == null && row.allows('edit'))
                          button('Edit', CalendarEdit(view, row)),
                        if (_readOnly == null && row.allows('cancel'))
                          button(
                            row.cancelled
                                ? 'Resolve alternatives'
                                : 'Cancel event',
                            CalendarCancel(view, row),
                          ),
                        if (_readOnly == null && row.allows('rsvp'))
                          for (final response in Rsvp.values)
                            button(
                              response == Rsvp.declined
                                  ? 'Decline'
                                  : _answer(response.name),
                              Schedule(
                                view,
                                CalendarAction.rsvp(row, response),
                              ),
                            ),
                      ],
                    ),
                    ..._alternatives(context, row),
                  ],
                ],
              ),
            ),
          ),
        ),
      ),
    );
  }
}

/// Start at the first live event, with older cards built upwards on demand.
/// Keep the split fixed while the calendar is open so clock changes don't
/// move the list under the reader.
class _EventList extends StatefulWidget {
  const _EventList({
    required this.agenda,
    required this.events,
    required this.header,
    required this.card,
  });
  final CalendarAgenda agenda;
  final List<CalendarRow> events;
  final Widget header;
  final Widget Function(BuildContext, CalendarRow) card;

  @override
  State<_EventList> createState() => _EventListState();
}

class _EventListState extends State<_EventList> {
  static const center = ValueKey('upcoming');
  late final int first = widget.agenda.firstLive(widget.events);

  @override
  Widget build(BuildContext context) {
    final events = widget.events;
    final split = first > 0 && first < events.length ? first : 0;
    return CustomScrollView(
      shrinkWrap: split == 0,
      center: split == 0 ? null : center,
      slivers: [
        if (split > 0)
          SliverList.builder(
            itemCount: split,
            itemBuilder: (context, i) =>
                widget.card(context, events[split - 1 - i]),
          ),
        SliverToBoxAdapter(key: center, child: widget.header),
        SliverList.builder(
          itemCount: events.length - split,
          itemBuilder: (context, i) => widget.card(context, events[split + i]),
        ),
      ],
    );
  }
}
