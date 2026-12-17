import 'package:flutter_test/flutter_test.dart';
import 'package:lalia/core/protocol.dart';
import 'package:lalia/ui/calendar_time.dart';
import 'package:lalia/ui/model.dart';
import 'package:lalia/ui/store.dart';

import 'until.dart';

CalendarDialog calendarView(Store store) {
  final view = store.state.dialog;
  if (view is! CalendarDialog) fail('Calendar closed');
  return view;
}

Future<void> _saved(Store store) async {
  await until(store, (s) => s.calendarRequest!.done);
  expect(store.state.calendarRequest!.error, isNull);
}

/// Use the editor's own draft ID and inclusive all-day end date.
Future<void> saveEvent(
  Store store,
  EventDetails details, {
  CalendarRow? before,
}) async {
  final view = calendarView(store);
  store.dispatch(CalendarEdit(view, before));
  void type(CalendarField field, String text) =>
      store.dispatch(CalendarTyped(view, field, text));
  type(CalendarField.title, details.title);
  type(CalendarField.description, details.description ?? '');
  if (details.allDay != store.state.agenda!.allDay) {
    store.dispatch(CalendarDecide(view, CalendarChoice.toggleAllDay));
  }
  String date(int ms) => details.allDay
      ? civilDate(ms)
      : DateTime.fromMillisecondsSinceEpoch(ms, isUtc: true).toIso8601String();
  type(CalendarField.start, date(details.startMs));
  type(CalendarField.end, date(details.endMs - (details.allDay ? 1 : 0)));
  store.dispatch(CalendarSave(view, store.state.agenda!.draft!));
  expect(store.state.calendarRequest?.action.details, details);
  await _saved(store);
}

Future<void> schedule(Store store, CalendarAction action) async {
  final view = calendarView(store);
  if (action.op == 'cancel') {
    store.dispatch(CalendarCancel(view, action.before!));
  }
  store.dispatch(Schedule(view, action));
  expect(store.state.calendarRequest?.action, same(action));
  await _saved(store);
}
