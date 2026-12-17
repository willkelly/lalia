// Two real paired chat stores. LALIA_PEER is the same executable used by
// peers_test.dart. Wait for each writer's local answer and the other
// side's unsolicited view independently.
import 'dart:convert';
import 'dart:io';

import 'package:flutter_test/flutter_test.dart';
import 'package:lalia/core/process_core.dart';
import 'package:lalia/core/protocol.dart';
import 'package:lalia/ui/model.dart';
import 'package:lalia/ui/store.dart';

import 'support/calendar_peers.dart';
import 'support/paired_profiles.dart';
import 'support/until.dart';

void main() {
  final executable = Platform.environment['LALIA_PEER'];
  test(
    'paired calendars separate organizers, reschedule and retire replies',
    () async {
      final root = await Directory.systemTemp.createTemp('lalia-calendar');
      addTearDown(() => root.delete(recursive: true));
      final (:dirs, :ids) = await pairedProfiles(executable!, root);
      Future<Store> open(int i) async {
        final core = await ProcessCore.start(executable, stateFile: dirs[i]);
        // Both organizers allocate the same local ID for their first event.
        final store = Store(core, clientId: 'c');
        addTearDown(() async {
          await core.close();
          store.dispose();
        });
        await until(store, (s) => s.activeChat != null);
        expect(store.state.core.calendar, isEmpty);
        store.dispatch(ShowCalendar('#dev', time: store.calendarTime));
        expect(store.state.dialog, isA<CalendarDialog>());
        return store;
      }

      CalendarRow row(Store store, String organizer) => store
          .state
          .core
          .calendar!
          .singleWhere((r) => r.organizer == organizer);

      final a = await open(0);
      final b = await open(1);
      const meeting = (
        title: 'Planning',
        description: 'Bring\nnotes',
        allDay: false,
        startMs: 1800000000001,
        endMs: 1800001800001,
      );
      await saveEvent(a, meeting);
      await saveEvent(b, meeting);
      for (final store in [a, b]) {
        await until(store, (s) => s.core.calendar!.length == 2);
        expect(
          store.state.core.calendar!.map((r) => r.organizer),
          unorderedEquals(ids),
        );
      }
      final first = row(b, ids[0]);
      expect(first.id, row(b, ids[1]).id);
      expect(first.details, meeting);
      expect(first.controls, ['rsvp']);
      await schedule(b, CalendarAction.rsvp(first, Rsvp.going));
      await until(a, (_) => row(a, ids[0]).rsvp == 'going');
      expect(row(a, ids[1]).rsvp, isNull);
      final current = row(a, ids[0]);
      expect(current.controls, ['edit', 'cancel']);
      const moved = (
        title: 'Planning',
        description: null,
        allDay: true,
        startMs: 1799971200000,
        endMs: 1800144000000,
      );
      await saveEvent(a, moved, before: current);
      await until(b, (_) => row(b, ids[0]).revision == 2);
      expect(row(b, ids[0]).details, moved);
      expect(row(b, ids[0]).rsvp, isNull);
      expect(row(b, ids[0]).rsvpReset, isTrue);
      expect(row(b, ids[0]).rsvpWaiting, isFalse);
      expect(row(a, ids[0]).rsvpReset, isFalse);
      // Even bypassing the UI guard, a late answer receives the same
      // refusal that the app must handle in a race with a reschedule.
      final seq = b.state.nextSeq;
      b.dispatch(
        Inject(Command.calendar(CalendarAction.rsvp(first, Rsvp.maybe))),
      );
      await until(b, (s) => s.core.seq == seq);
      expect(b.state.core.errorKind, 'stale_revision');
      expect(row(b, ids[0]).rsvpReset, isTrue);
      await schedule(b, CalendarAction.rsvp(row(b, ids[0]), Rsvp.declined));
      expect(row(b, ids[0]).rsvpReset, isFalse);
      await until(a, (_) => row(a, ids[0]).rsvp == 'declined');
      await schedule(a, CalendarAction.cancel(row(a, ids[0])));
      await until(b, (_) => row(b, ids[0]).cancelled);
      for (final store in [a, b]) {
        final cancelled = row(store, ids[0]);
        expect(cancelled.details, moved);
        expect(cancelled.revision, 3);
        expect(cancelled.rsvp, isNull);
        expect(cancelled.rsvpReset, isFalse);
        expect(cancelled.controls, isEmpty);
        expect(row(store, ids[1]).details, meeting);
        expect(row(store, ids[1]).revision, 1);
      }
      // Same chat and ID, different organizer. Nobody ever answered this
      // invitation, so there is no previous choice to warn about.
      await saveEvent(b, moved, before: row(b, ids[1]));
      await until(a, (_) => row(a, ids[1]).revision == 2);
      final unanswered = row(a, ids[1]);
      expect(unanswered.rsvp, isNull);
      expect(unanswered.rsvpReset, isFalse);
      expect(unanswered.rsvpWaiting, isFalse);
      expect(unanswered.allows('rsvp'), isTrue);
    },
    skip: executable == null ? 'LALIA_PEER is not set' : null,
  );

  test(
    'a downgraded guest holds both readable and opaque answers for replay',
    () async {
      final root = await Directory.systemTemp.createTemp('lalia-calendar');
      addTearDown(() => root.delete(recursive: true));
      // Fixed test identities make the pair hash and BLAKE3 checksum of
      // this newer driver's saved calendar reproducible.
      for (final (name, seed) in [('a', 0), ('b', 1)]) {
        final dir = await Directory('${root.path}/$name').create();
        await File('${dir.path}/identity').writeAsBytes(List.filled(32, seed));
      }
      final (:dirs, :ids) = await pairedProfiles(executable!, root);
      const pair =
          '612f0b81dda4f0778aa5f4a9b54265adf6ba560aea6edf3d8fffbd7d40f9f06c';
      const checksum = 'CkxaP69aW7jMSll/z9YcAyqYiOaKwhhI+1/3jbtitNM=';
      const answers = {'known': 'going', 'opaque': 'remote'};
      final saved = jsonEncode({
        'local': ids[1],
        'remote': ids[0],
        'rows': [
          for (final answer in answers.entries)
            {
              'organizer': ids[0],
              'event': {
                'chat': '#dev',
                'id': answer.key,
                'revision': 1,
                'cancelled': false,
                'details': {
                  'title': 'Planning',
                  'start_ms': 100,
                  'end_ms': 200,
                },
              },
              'reply': {'serial': 1, 'response': answer.value},
            },
        ],
      });
      await File(
        '${dirs[1]}/calendar-$pair.state',
      ).writeAsBytes([...base64Decode(checksum), ...utf8.encode(saved)]);

      final guest = await ProcessCore.start(executable, stateFile: dirs[1]);
      addTearDown(guest.close);
      final opened = guest.snapshots.firstWhere((s) => s.seq == 1);
      guest.send(const Command.snapshot(), 1);
      final offline = await opened;
      expect(offline.calendarError, isNull);
      expect(offline.calendar!.map((r) => r.id), answers.keys);
      expect(offline.calendar!.map((r) => r.rsvpWaiting), [true, true]);
      expect(offline.calendar!.first.rsvp, 'going');
      expect(offline.calendar!.last.rsvpUnsupported, isTrue);
      expect(offline.calendar!.last.allows('rsvp'), isFalse);

      // The original invitations release both answers. No further guest
      // command should be needed to clear the waiting flags in Dart.
      final released = guest.snapshots.firstWhere(
        (s) => s.online && s.calendar!.every((r) => !r.rsvpWaiting),
      );
      final owner = await ProcessCore.start(executable, stateFile: dirs[0]);
      addTearDown(owner.close);
      final received = owner.snapshots.firstWhere(
        (s) =>
            s.calendar!.length == 2 &&
            s.calendar!.first.rsvp == 'going' &&
            s.calendar!.last.rsvpUnsupported,
      );
      const meeting = (
        title: 'Planning',
        description: null,
        allDay: false,
        startMs: 100,
        endMs: 200,
      );
      for (final (i, id) in answers.keys.indexed) {
        owner.send(
          Command.calendar(CalendarAction.create('#dev', id, meeting)),
          i + 1,
        );
      }
      final replayed = await released;
      expect(replayed.seq, isNull);
      expect(replayed.calendar!.last.rsvpUnsupported, isTrue);
      final opaque = (await received).calendar!.last;
      expect(opaque.rsvp, isNull);
      expect(opaque.details, meeting);
      expect(opaque.allows('edit'), isTrue);
      expect(opaque.allows('cancel'), isTrue);
    },
    skip: executable == null ? 'LALIA_PEER is not set' : null,
  );
}
