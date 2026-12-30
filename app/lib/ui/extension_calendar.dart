part of 'extension_pane.dart';

typedef _Action = ExtensionCalendarActionDto;
typedef _Step = ExtensionCalendarStepDto;
const _dayMs = Duration.millisecondsPerDay;

// CBOR stores the complement of a negative integer. The same thresholds
// apply to a text header, using the UTF-8 length.
int _encoded(int n) => switch (n < 0 ? -1 - n : n) {
  < 24 => 1,
  <= 0xff => 2,
  <= 0xffff => 3,
  <= 0xffffffff => 5,
  _ => 9,
};

String _day(DateTime date) =>
    '${date.day} ${monthOf(date.millisecondsSinceEpoch, utcOffset)}';

String _when(ExtensionEventValueDto value, CalendarOffset offset) {
  final start = value.start.toInt(), end = value.end.toInt();
  if (value.allDay) {
    final first = _day(calendarWall(start * _dayMs, utcOffset));
    final last = _day(calendarWall((end - 1) * _dayMs, utcOffset));
    return '${first == last ? first : '$first – $last'} · All day';
  }
  return '${eventTime(start, offset: offset)} – ${eventTime(end, offset: offset)}';
}

class _Endpoint {
  _Endpoint(DateTime wall, int? instant)
    : date = DraftController()..text = eventDate(wall),
      time = DraftController()..text = calendarClock(wall, true),
      chosen = instant;

  final DraftController date, time;
  int? chosen;

  List<int> choices(bool allDay, CalendarOffset offset) {
    final day = date.text;
    final clock = allDay ? '00:00' : time.text;
    final wall = DateTime.tryParse('${day}T${clock}Z');
    // DateTime normalizes overflows, including 31 February.
    if (wall == null ||
        wall.year < 1 ||
        wall.year > 9999 ||
        day != eventDate(wall) ||
        clock != calendarClock(wall, true)) {
      return const [];
    }
    if (allDay) return [wall.millisecondsSinceEpoch ~/ _dayMs];
    return calendarInstants(wall, offset);
  }

  int? resolve(List<int> choices) =>
      choices.contains(chosen) ? chosen : choices.singleOrNull;
}

class _EventDraft {
  _EventDraft(ExtensionCalendarDto page, this.original, Store store) {
    final value = original?.value;
    allDay = value?.allDay ?? true;
    final now = calendarWall(store.wallClock(), store.calendarOffset);
    final first = DateTime.utc(
      page.year,
      page.month,
      now.month == page.month &&
              now.year == page.year &&
              now.day >= page.firstDay &&
              now.day <= page.lastDay
          ? now.day
          : page.firstDay,
      9,
    );
    _Endpoint edge(int? stamp, bool end) {
      if (stamp == null) {
        return _Endpoint(first.add(Duration(hours: end ? 1 : 0)), null);
      }
      if (allDay) {
        final day = stamp - (end ? 1 : 0);
        return _Endpoint(
          calendarWall(
            day * _dayMs,
            utcOffset,
          ).add(Duration(hours: end ? 10 : 9)),
          null,
        );
      }
      return _Endpoint(calendarWall(stamp, store.calendarOffset), stamp);
    }

    start = edge(value?.start.toInt(), false);
    end = edge(value?.end.toInt(), true);
    fields = [
      for (var i = 0; i < page.rules.length; i++)
        DraftController()..text = value?.fields[i] ?? '',
    ];
  }

  ExtensionEventDto? original;
  late bool allDay;
  late final _Endpoint start, end;
  late final List<DraftController> fields;
  Iterable<DraftController> get inputs => [
    start.date,
    start.time,
    end.date,
    end.time,
    ...fields,
  ];

  void dispose() {
    for (final controller in inputs) {
      controller.dispose();
    }
  }
}

mixin _Calendar on _PaneState {
  (String, BigInt) get _slot => (widget.pane.id, widget.run.grant);
  _EventDraft? get _draft => widget.pane.drafts._events[_slot];
  ExtensionDrawingDto? _warning;
  (String, String?)? _remove;

  void _resetCalendar() {
    _warning = null;
    _remove = null;
  }

  void _checkCalendar(ExtensionDrawingDto? next) {
    final before = _held;
    if (before == null || before.calendar == null) return;
    if (next == null ||
        next.calendar == null ||
        before.exposure != next.exposure ||
        before.revision != next.revision) {
      _resetCalendar();
      return;
    }
    final readers = next.calendar!.readers;
    final asked = _warning?.calendar?.readers;
    _warning =
        readers != null &&
            asked != null &&
            listEquals(readers.old, asked.old) &&
            listEquals(readers.unknown, asked.unknown)
        ? next
        : null;
  }

  bool _live(ExtensionDrawingDto drawing) {
    if (!mounted ||
        _withdrawn ||
        !widget.pane.visible ||
        !widget.pane.focused ||
        !widget.view.focused ||
        ModalRoute.isCurrentOf(context) == false ||
        _exposure != drawing.exposure ||
        _sent == drawing.revision) {
      return false;
    }
    final run = widget.pane.store.paneHost?.pane(widget.pane.id);
    return run != null &&
        run.instance == widget.run.instance &&
        run.phase == ExtensionPhaseDto.on_ &&
        run.drawing == drawing;
  }

  Future<void> _pressDate(
    ExtensionDrawingDto drawing,
    _Action action, {
    ExtensionEventDto? event,
    ExtensionUnreadableEventDto? unreadable,
    ExtensionEventValueDto? value,
  }) async {
    if (!_live(drawing)) return;
    final saving = value != null || action == _Action.remove;
    final draft = _draft;
    if (saving &&
        (widget.run.choices.records?.save != true || drawing.error != null)) {
      return;
    }
    if (value != null &&
        (draft == null ||
            draft.inputs.any(
              (field) =>
                  field.beforePreedit != null || field.value.composing.isValid,
            ))) {
      return;
    }
    if (action == _Action.create && drawing.calendar?.readers?.ask == true) {
      setState(() => _warning = drawing);
      return;
    }
    if (action == _Action.createAnyway && drawing != _warning) return;
    final target = event?.target ?? unreadable?.target;
    if (action == _Action.remove &&
        (target == null || _remove != (target, event?.version))) {
      return;
    }
    final drafts = widget.pane.drafts;
    final slot = _slot;
    // A late reply can arrive after returning to this pane or after a
    // keyboard edit. Picking the other occurrence of a repeated hour
    // changes the instant without changing any of the text.
    final submitted = draft?.inputs.map((field) => field.text).toList();
    final chosen = (draft?.start.chosen, draft?.end.chosen);
    setState(() {
      _resetCalendar();
      _sent = drawing.revision;
      _error = null;
    });
    try {
      await widget.host.calendar(
        slot.$1,
        slot.$2,
        ExtensionCalendarPressDto(
          exposure: drawing.exposure,
          revision: drawing.revision,
          action: action,
          actionId: saving ? newActionId() : null,
          target: target,
          value: value,
        ),
      );
      if (value != null &&
          draft != null &&
          drafts._events[slot] == draft &&
          draft.allDay == value.allDay &&
          chosen == (draft.start.chosen, draft.end.chosen) &&
          draft.original?.version == event?.version &&
          listEquals(
            submitted,
            draft.inputs.map((field) => field.text).toList(),
          )) {
        drafts._forgetEvent(slot);
      }
      if (mounted) setState(() {});
    } on ExtensionFailureDto catch (failure) {
      if (!mounted || _withdrawn || _exposure != drawing.exposure) return;
      setState(() {
        _error = failure == ExtensionFailureDto.uncertain
            ? 'Check the calendar to see whether your change was saved.'
            : 'This changed just now. Look again.';
      });
    }
  }

  String _title(ExtensionEventDto event) {
    final title = event.value.fields.first.trim().replaceAll(
      labelControls,
      '�',
    );
    return title.isEmpty ? 'Untitled event' : title;
  }

  List<Widget> _eventActions(
    ExtensionDrawingDto drawing,
    String target,
    String author, {
    ExtensionEventDto? event,
    ExtensionUnreadableEventDto? unreadable,
    VoidCallback? edit,
  }) {
    final id = (target, event?.version);
    final name = author.replaceAll(labelControls, '�');
    final title = event == null ? null : _title(event);
    if (_remove == id) {
      return [
        Semantics(
          liveRegion: true,
          child: Text(
            title == null
                ? "Remove an event by $name that can't be read, for everyone?"
                : 'Remove ‘$title’ by $name for everyone?',
          ),
        ),
        Wrap(
          key: ValueKey((id, 'confirm')),
          children: [
            TextButton(
              onPressed: () => setState(_resetCalendar),
              child: const Text('Cancel'),
            ),
            TextButton(
              onPressed: () => _pressDate(
                drawing,
                _Action.remove,
                event: event,
                unreadable: unreadable,
              ),
              child: const Text('Remove for everyone'),
            ),
          ],
        ),
      ];
    }
    return [
      Wrap(
        key: ValueKey((id, 'actions')),
        children: [
          if (edit != null)
            TextButton(onPressed: edit, child: Text('Edit $title')),
          TextButton(
            onPressed: () {
              if (_live(drawing)) setState(() => _remove = id);
            },
            child: title == null
                ? Text(
                    'Remove',
                    semanticsLabel: 'Remove unreadable event by $name',
                  )
                : Text('Remove $title'),
          ),
        ],
      ),
    ];
  }

  List<Widget> _calendar(
    ExtensionDrawingDto drawing,
    ExtensionCalendarDto page,
  ) {
    final look = Look.of(context);
    final save = widget.run.choices.records?.save == true;
    final month = monthOf(
      DateTime.utc(page.year, page.month).millisecondsSinceEpoch,
      utcOffset,
    );
    final heading = page.step == _Step.month
        ? month
        : page.firstDay == page.lastDay
        ? '${page.firstDay} $month'
        : '${page.firstDay}–${page.lastDay} $month';
    final crowded = drawing.error == ExtensionDrawingErrorDto.tooMuch;
    final draft = _draft;
    void edit(ExtensionEventDto? event) {
      if (!_live(drawing) || !save || _draft != null) return;
      setState(() {
        _resetCalendar();
        _error = null;
        widget.pane.drafts._events[_slot] = _EventDraft(
          page,
          event,
          widget.pane.store,
        );
      });
    }

    Widget move(String label, _Action action, [bool enabled = true]) =>
        TextButton(
          onPressed: enabled ? () => _pressDate(drawing, action) : null,
          child: Text(label),
        );
    return [
      Semantics(
        header: true,
        child: Text(heading, style: Theme.of(context).textTheme.titleMedium),
      ),
      if (page.readers case final readers?) OlderReaders(readers.inline),
      if (!save || draft == null || crowded)
        Wrap(
          children: [
            if (crowded && page.step != _Step.day)
              move(
                page.step == _Step.month ? 'Show by week' : 'Show by day',
                _Action.narrow,
              ),
            if (page.step != _Step.month)
              move('Whole month', _Action.wholeMonth),
            move(
              'Previous ${page.step.name}',
              _Action.previous,
              page.year != 1 || page.month != 1 || page.firstDay != 1,
            ),
            move('Today', _Action.today),
            move(
              'Next ${page.step.name}',
              _Action.next,
              page.year != 9999 || page.month != 12 || page.lastDay != 31,
            ),
            if (save && drawing.error == null)
              TextButton(
                onPressed: () => edit(null),
                child: const Text('New event'),
              ),
          ],
        ),
      if (page.more) const Text('More events on this day than fit here'),
      if (save && draft != null)
        ..._editor(drawing, page, draft)
      else ...[
        if (page.events.isEmpty && drawing.error == null)
          Text('No events this ${page.step.name}'),
        for (final event in page.events) ...[
          const Divider(),
          Text(_when(event.value, widget.pane.store.calendarOffset)),
          Text(_title(event), style: Theme.of(context).textTheme.titleSmall),
          if (event.damaged)
            Text(
              "One version of this event can't be read here.",
              style: TextStyle(color: look.dim),
            ),
          for (final (index, value) in event.value.fields.indexed)
            if (index != 0 && value.isNotEmpty)
              Text(
                '${page.rules[index].label.replaceAll(labelControls, '�')}: $value',
              ),
          Text(
            'By ${event.author.replaceAll(labelControls, '�')}',
            style: TextStyle(color: look.dim),
          ),
          if (save)
            ..._eventActions(
              drawing,
              event.target,
              event.author,
              event: event,
              edit: () => edit(event),
            ),
        ],
        if (page.unreadable.isNotEmpty) ...[
          const Divider(),
          Text(
            page.unreadable.length == 1
                ? "One event can't be read here."
                : page.moreUnreadable
                ? "More than ${page.unreadable.length} events can't be read here."
                : "${page.unreadable.length} events can't be read here.",
            style: TextStyle(color: look.dim),
          ),
          for (final item in page.unreadable) ...[
            Text(
              'By ${item.author.replaceAll(labelControls, '�')}',
              style: TextStyle(color: look.dim),
            ),
            if (save)
              ..._eventActions(
                drawing,
                item.target,
                item.author,
                unreadable: item,
              ),
          ],
        ],
      ],
    ];
  }

  List<Widget> _editor(
    ExtensionDrawingDto drawing,
    ExtensionCalendarDto page,
    _EventDraft draft,
  ) {
    final store = widget.pane.store;
    final old = draft.original;
    final current = page.events
        .where((e) => e.target == old?.target)
        .firstOrNull;
    final changed = old != null && old.version != current?.version;
    final offset = store.calendarOffset;
    final starts = draft.start.choices(draft.allDay, offset);
    final ends = draft.end.choices(draft.allDay, offset);
    final start = draft.start.resolve(starts);
    final last = draft.end.resolve(ends);
    final end = last == null ? null : last + (draft.allDay ? 1 : 0);
    final fields = [for (final field in draft.fields) field.text];
    final left = start == null || end == null
        ? null
        : (current?.budget ?? page.budget) -
              _encoded(start) -
              _encoded(end) -
              fields.fold<int>(0, (sum, text) {
                final n = utf8.encode(text).length;
                return sum + _encoded(n) + n;
              });
    final unit = draft.allDay ? 1 : _dayMs;
    final problem = start == null || end == null
        ? 'Check the dates and times.'
        : start >= end
        ? 'The event must end after it starts.'
        : start < -719162 * unit || end >= 2932897 * unit
        ? 'Choose dates within years 1–9999.'
        : null;
    final valid =
        drawing.error == null &&
        !changed &&
        problem == null &&
        left != null &&
        left >= 0 &&
        page.rules.indexed.every((pair) {
          final text = fields[pair.$1];
          return (!pair.$2.mandatory || text.trim().isNotEmpty) &&
              (pair.$2.multiline ||
                  !RegExp(r'[\x00-\x1f\x7f-\x9f\u2028\u2029]').hasMatch(text));
        });
    void update(VoidCallback change) => setState(() {
      _resetCalendar();
      _error = null;
      change();
    });
    Widget field(
      DraftController controller,
      String label, {
      bool multiline = false,
    }) => TextField(
      key: ObjectKey(controller),
      controller: controller,
      readOnly: _sent == drawing.revision,
      decoration: InputDecoration(labelText: label),
      maxLines: multiline ? 5 : 1,
      textInputAction: multiline
          ? TextInputAction.newline
          : TextInputAction.next,
      onChanged: (_) => update(() {}),
    );
    List<Widget> edge(_Endpoint point, String name, List<int> choices) => [
      field(point.date, '$name date (YYYY-MM-DD)'),
      if (!draft.allDay) field(point.time, '$name time (HH:MM)'),
      if (choices.length > 1)
        Wrap(
          children: [
            for (final instant in choices)
              ChoiceChip(
                label: Text('$name ${calendarZone(offset(instant))}'),
                selected: point.chosen == instant,
                onSelected: (_) => update(() => point.chosen = instant),
              ),
          ],
        ),
    ];
    void submit(_Action action) {
      if (!valid || start == null || end == null) return;
      unawaited(
        _pressDate(
          drawing,
          action,
          event: current,
          value: ExtensionEventValueDto(
            allDay: draft.allDay,
            start: start,
            end: end,
            fields: fields,
          ),
        ),
      );
    }

    return [
      if (changed && drawing.error == null) ...[
        const Text('This changed just now. Look again.'),
        if (current != null) ...[
          Text(_when(current.value, offset)),
          for (final value in current.value.fields) Text(value),
          TextButton(
            key: ValueKey(current.version),
            onPressed: () {
              if (_live(drawing)) update(() => draft.original = current);
            },
            child: const Text('Keep editing my draft'),
          ),
        ] else ...[
          Text(
            page.step == _Step.month
                ? 'This event is no longer in this month.'
                : 'This event is no longer in view.',
          ),
          TextButton(
            onPressed: () {
              if (_live(drawing)) update(() => draft.original = null);
            },
            child: const Text('Keep as a new event'),
          ),
        ],
      ],
      for (final (index, rule) in page.rules.indexed)
        field(
          draft.fields[index],
          '${rule.label.replaceAll(labelControls, '�')}${rule.mandatory ? ' (required)' : ''}',
          multiline: rule.multiline,
        ),
      CheckboxListTile(
        contentPadding: EdgeInsets.zero,
        title: const Text('All day'),
        value: draft.allDay,
        onChanged: (v) => update(() => draft.allDay = v!),
      ),
      ...edge(draft.start, 'Start', starts),
      ...edge(draft.end, draft.allDay ? 'Last' : 'End', ends),
      if (problem != null) Text(problem),
      if (left != null)
        Text(
          '${left.abs()} ${left.abs() == 1 ? 'byte' : 'bytes'} '
          '${left < 0 ? 'over the limit' : 'left'}',
        ),
      if (_warning == drawing && page.readers != null && valid)
        ConfirmReaders(
          warning: page.readers!,
          kind: ReaderKind.dated,
          channel:
              store.extensionChannels[widget.run.choices.channel] ??
              'this channel',
          cancel: () => setState(_resetCalendar),
          start: () => submit(_Action.createAnyway),
        )
      else
        Wrap(
          children: [
            TextButton(
              onPressed: () =>
                  update(() => widget.pane.drafts._forgetEvent(_slot)),
              child: const Text('Cancel'),
            ),
            TextButton(
              onPressed: valid
                  ? () => submit(old == null ? _Action.create : _Action.edit)
                  : null,
              child: const Text('Submit'),
            ),
          ],
        ),
    ];
  }
}
