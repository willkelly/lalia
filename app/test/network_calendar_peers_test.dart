// Three real Stores. Alice and Carol can only exchange events through Bob.
import 'dart:io';

import 'package:flutter_test/flutter_test.dart';
import 'package:lalia/core/process_core.dart';
import 'package:lalia/core/protocol.dart';
import 'package:lalia/ui/model.dart';
import 'package:lalia/ui/store.dart';

import 'support/calendar_peers.dart';
import 'support/network_profiles.dart';
import 'support/until.dart';

Future<Store> _open(NetworkProfile profile) async {
  final core = await ProcessCore.start(
    profile.executable,
    stateFile: profile.dir,
  );
  final store = Store(core, clientId: 'calendar');
  addTearDown(() async {
    try {
      await store.close();
    } finally {
      expect(await core.close(), 0);
    }
  });
  await until(store, (s) => s.baseline);
  await store.flushChannelPreferences();
  expect(store.state.core.networkId, isNotNull);
  expect(store.state.core.calendar, isEmpty);
  store.dispatch(SelectChat(safeChannel.id));
  expect(store.state.activeChat, safeChannel.id);
  store.dispatch(ShowCalendar(safeChannel.id, time: store.calendarTime));
  expect(store.state.dialog, isNull);
  store.dispatch(SelectChat(generalChannel.id));
  store.dispatch(ShowCalendar(generalChannel.id, time: store.calendarTime));
  expect(calendarView(store).chat, generalChannel.id);
  return store;
}

String _account(Store store) {
  final core = store.state.core;
  return core.networkNames[core.localEndpoint]!.account!;
}

CalendarRow _event(Store store) => store.state.core.calendar!.single;

void main() {
  final peer = Platform.environment['LALIA_PEER'];
  test(
    'General relays all-day events and retires each account’s RSVP on reschedule',
    () async {
      final root = await Directory.systemTemp.createTemp(
        'lalia-network-calendar-',
      );
      addTearDown(() => root.delete(recursive: true));
      // Identical display names expose the certified accounts in network_names
      // without giving the calendar a unique name to key replies by.
      final (:alice, :bob, :carol) = await networkProfiles(
        root,
        peer!,
        displayName: 'Sam',
      );
      final a = await _open(alice);
      final b = await _open(bob);
      final c = await _open(carol);
      final stores = [a, b, c];
      final organizer = _account(a);
      final bobId = _account(b);
      final carolId = _account(c);
      expect({organizer, bobId, carolId}, hasLength(3));

      EventDetails trip(int day) => (
        title: 'Trip',
        description: 'Bring a tent',
        allDay: true,
        startMs: DateTime.utc(2032, 6, day).millisecondsSinceEpoch,
        endMs: DateTime.utc(2032, 6, day + 2).millisecondsSinceEpoch,
      );
      await saveEvent(a, trip(1));
      final id = a.state.calendarRequest!.action.id;

      Future<void> checkViews(
        int revision,
        EventDetails details, {
        Map<String, Rsvp> replies = const {},
        bool cancelled = false,
      }) async {
        for (final store in stores) {
          await until(
            store,
            (s) =>
                s.core.calendarError != null ||
                s.core.calendar!.any(
                  (r) =>
                      r.revision >= revision &&
                      r.attendees.length >= replies.length,
                ),
          );
          expect(store.state.core.calendarError, isNull);
          expect(store.state.core.rows, isEmpty);
          final row = _event(store);
          expect(row.key, (generalChannel.id, organizer, id));
          expect(row.mine, store == a);
          expect(row.revision, revision);
          expect(row.scheduleId, _event(a).scheduleId);
          expect(row.details, details);
          expect(row.cancelled, cancelled);
          expect(row.attendees, replies);
          expect(row.rsvp, replies[_account(store)]?.name);
          expect(row.rsvpWaiting, isFalse);
          if (cancelled) {
            expect(row.controls, isEmpty);
          } else {
            expect(row.controls, row.mine ? ['edit', 'cancel'] : ['rsvp']);
          }
        }
      }

      await checkViews(1, trip(1));
      final invitation = _event(b);
      // Both guests answer the original invitation before either receipt.
      await Future.wait([
        schedule(b, CalendarAction.rsvp(invitation, Rsvp.going)),
        schedule(c, CalendarAction.rsvp(_event(c), Rsvp.declined)),
      ]);
      await checkViews(
        1,
        trip(1),
        replies: {bobId: Rsvp.going, carolId: Rsvp.declined},
      );
      expect(_event(a).scheduleId, invitation.scheduleId);

      await saveEvent(a, trip(8), before: _event(a));
      await checkViews(2, trip(8));
      final moved = _event(a).scheduleId;
      expect(moved, isNot(invitation.scheduleId));
      expect(_event(a).rsvpReset, isFalse);
      expect(_event(b).rsvpReset, isTrue);
      expect(_event(c).rsvpReset, isTrue);

      // The UI drops a stale callback. Send the same command directly to
      // simulate a reply already in flight when the new schedule arrived.
      final stale = CalendarAction.rsvp(invitation, Rsvp.maybe);
      final seq = b.state.nextSeq;
      b.dispatch(Schedule(calendarView(b), stale));
      expect(b.state.nextSeq, seq);
      final answer = b.core.snapshots.firstWhere((s) => s.seq == seq);
      b.core.send(Command.calendar(stale), seq);
      final receipt = await answer;
      expect(receipt.errorKind, 'stale_revision');
      expect(receipt.calendar!.single.scheduleId, moved);
      expect(receipt.calendar!.single.attendees, isEmpty);

      await schedule(c, CalendarAction.rsvp(_event(c), Rsvp.going));
      await checkViews(2, trip(8), replies: {carolId: Rsvp.going});
      expect(_event(a).scheduleId, moved);
      expect(_event(b).rsvpReset, isTrue);
      expect(_event(c).rsvpReset, isFalse);

      await schedule(a, CalendarAction.cancel(_event(a)));
      await checkViews(3, trip(8), cancelled: true);
      expect(_event(a).scheduleId, isNot(moved));
      for (final store in stores) {
        expect(_event(store).rsvpReset, isFalse);
      }
    },
    skip: peer == null ? 'LALIA_PEER is not set' : null,
  );
}
