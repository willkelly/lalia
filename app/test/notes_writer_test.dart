import 'dart:async';
import 'dart:io';

import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:hegeltest_flutter/hegeltest_flutter.dart'
    show booleans, integers, sampled;
import 'package:lalia/core/links.dart';
import 'package:lalia/core/protocol.dart';
import 'package:lalia/core/reference_core.dart';
import 'package:lalia/ui/app.dart';
import 'package:lalia/ui/drafts.dart';
import 'package:lalia/ui/drafts_io.dart';
import 'package:lalia/ui/model.dart';
import 'package:lalia/ui/notes_sync.dart';
import 'package:lalia/ui/store.dart';

import 'support/hegel.dart';
import 'support/wire.dart';

// A controllable durability boundary. Each acknowledgement releases
// exactly one write. Overlapping calls would make the test fail.
class Held implements DraftWriter {
  Held(this.disk);
  final DraftStorage disk;
  final writes = <DraftCheckpoint>[];
  Completer<void>? pending;
  bool closed = false;
  Object? closeFailure;

  @override
  DraftBook open(DraftProfile profile) => disk.open(profile);

  @override
  Future<void> replace(DraftCheckpoint notes) {
    expectSync(pending, isNull);
    expectSync(closed, isFalse);
    writes.add(notes);
    pending = Completer<void>();
    return pending!.future;
  }

  Future<void> acknowledge() {
    final current = pending!;
    pending = null;
    disk.replace(writes.last);
    current.complete();
    return current.future;
  }

  void fail(DraftFailure error) {
    final current = pending!;
    pending = null;
    current.completeError(error);
  }

  @override
  String setAside() => disk.setAside();

  @override
  void close() {
    expectSync(pending, isNull);
    closed = true;
    disk.close();
    if (closeFailure case final error?) throw error;
  }
}

final key = noteLink('#dev', 'notes');

enum _Action { type, save, reply, discard }

void type(Store store, String text, [String chat = '#dev']) =>
    store.dispatch(NoteInput(noteLink(chat, 'notes'), Typed(text, 0, 0)));

void vanish(Store store, Wire wire) {
  final missing = wire.machine.handle({'op': 'snapshot'}).toJson()
    ..remove('docs');
  store.dispatch(CoreSnapshot(Snapshot.fromJson(missing)));
}

void discard(Store store) {
  store.dispatch(const ReviewDrafts());
  store.discardUnavailable(store.unavailableDrafts.single);
  store.dispatch(const Escape());
}

Command peer(String text) => Command.edited(
  chat: '#dev',
  id: 'notes',
  author: 'mira',
  at: 0,
  delete: 0,
  insert: text,
);

void main() {
  late Directory dir;
  late String path;
  late Wire wire;
  late Held writer;
  late Store store;

  setUp(() {
    dir = Directory.systemTemp.createTempSync('writer-');
    path = '${dir.path}/chat';
    File('$path.lock').createSync();
    writer = Held(DraftStorage(LocalDraftFile(path)));
    wire = Wire(ReferenceMachine());
    store = Store(wire, clientId: 'a', drafts: NoteDrafts.using(writer))
      ..dispatch(const OpenNote('#dev', 'notes'));
    wire.hold = true;
  });
  tearDown(() {
    if (!writer.closed) store.dispose();
    dir.deleteSync(recursive: true);
  });

  test(
    'safe mode between checkpoint and release holds the exact edit',
    () async {
      type(store, 'one');
      store.dispatch(
        CoreSnapshot(
          Snapshot.fromJson({
            ...wire.machine.handle({'op': 'snapshot'}).toJson(),
            'safe_mode': 'text_only',
          }),
        ),
      );
      await writer.acknowledge();
      expect(await store.flushDrafts(), isTrue);
      expect(wire.ops('edit'), isEmpty);
      final token = writer.writes.single.notes.single['token'];
      wire.happen(const Command.snapshot());
      await writer.acknowledge();
      expect(wire.ops('edit').single['edit_token'], token);
      wire.deliver();
      await writer.acknowledge();
      expect(store.state.docAt(key)?.text, 'one');
    },
  );

  test(
    'restart at a generated cut recovers only durable or committed typing',
    () async {
      await store.close();
      await checkProperty((tc) async {
        // Append unique letters. With no concurrent writer a commit is
        // exactly the offered text. Track the two boundaries independently:
        // a release needs a save, but a save need not reach the core.
        final disk = File('$path.lock.drafts/saved');
        if (disk.existsSync()) disk.deleteSync();
        writer = Held(DraftStorage(LocalDraftFile(path)));
        wire = Wire(ReferenceMachine());
        store = Store(wire, clientId: 'a', drafts: NoteDrafts.using(writer))
          ..dispatch(const OpenNote('#dev', 'notes'));
        wire.hold = true;
        var live = '', committed = '';
        String? offered, flying;
        final released = <String>[];
        ({String text, String? offer})? writing, saved;
        var dirty = false;
        void changed() {
          if (writing == null) {
            writing = (text: live, offer: offered);
            dirty = false;
          } else {
            dirty = true;
          }
        }

        final steps = tc.draw(integers(min: 1, max: 32));
        for (var i = 0; i < steps; i++) {
          final action = tc.draw(
            sampled([
              _Action.type,
              if (writing != null) _Action.save,
              if (flying != null) _Action.reply,
              if (offered != null) _Action.discard,
            ]),
          );
          switch (action) {
            case _Action.type:
              live += String.fromCharCode(0x4e00 + i);
              offered ??= live;
              type(store, live);
              changed();
            case _Action.save:
              saved = writing;
              writing = null;
              if (dirty) changed();
              if (flying == null &&
                  offered != null &&
                  saved!.offer == offered) {
                flying = offered;
                released.add(offered);
              }
              await writer.acknowledge();
            case _Action.reply:
              committed = flying!;
              flying = null;
              offered = live == committed ? null : live;
              wire.deliverAll();
              changed();
            case _Action.discard:
              vanish(store, wire);
              discard(store);
              // A discarded request that already left may still commit.
              wire.deliverAll();
              wire.happen(const Command.snapshot());
              committed = flying ?? committed;
              live = committed;
              flying = offered = null;
              changed();
          }
          expect(store.draftError, isNull);
          expect(writer.pending != null, writing != null);
          expect(wire.ops('edit').map((e) => e['text']), released);
          expect(store.state.notes[key]?.text, live);
          expect(store.state.docAt(key)?.text, committed);
        }

        // Crash before the next write lands. The core can also have read
        // the command without the window having received its answer.
        if (flying != null && tc.draw(booleans())) {
          while (wire.waiting.isNotEmpty) {
            wire.swallow();
          }
          committed = flying;
        }
        final closing = store.close();
        if (writing != null) writer.fail(DraftFailure.storage);
        await closing;
        final next = Wire(wire.machine);
        final resumed = Store(
          next,
          clientId: 'b',
          drafts: NoteDrafts(LocalDraftFile(path)),
        )..dispatch(const OpenNote('#dev', 'notes'));
        try {
          final offer = saved?.offer;
          expect(resumed.draftError, isNull);
          expect(next.ops('edit').map((e) => e['text']), [
            if (offer != null && offer != committed) offer,
            if (offer != null && saved!.text != offer) saved.text,
          ]);
          expect(
            resumed.state.docAt(key)?.text,
            offer == null ? committed : saved!.text,
          );
          expect(resumed.state.notes[key]?.kept, isEmpty);
          expect(disk.existsSync(), isFalse);
        } finally {
          await resumed.close();
        }
      }, testCases: 100);
    },
  );

  test(
    'one outstanding write, one coalesced successor across note switches',
    () async {
      type(store, 'A');
      type(store, 'AB');
      type(store, 'ABC');
      store.dispatch(const OpenNote('#general', 'notes'));
      type(store, 'other', '#general');
      expect(writer.writes, hasLength(1));
      expect(wire.ops('edit'), isEmpty);
      await writer.acknowledge();
      expect(wire.ops('edit').single['text'], 'A');
      expect(writer.writes.last.notes.map((e) => e['draft']), ['ABC', 'other']);
      expect(store.state.notes[key]?.text, 'ABC');
      await writer.acknowledge();
      expect(wire.ops('edit').map((e) => e['text']), ['A', 'other']);
      expect(writer.writes, hasLength(2));
      expect(await store.flushDrafts(), isTrue);
    },
  );

  test(
    'a reply overtakes a save of later typing; the new edit waits for its own proof',
    () async {
      type(store, 'one');
      await writer.acknowledge();
      type(store, 'one two');
      type(store, 'one two three');
      wire.deliver();
      expect(store.state.notes[key]?.base, 'one');
      await writer.acknowledge();
      expect(wire.ops('edit'), hasLength(1));
      expect(writer.writes.last.notes.single['revision'], 1);
      expect(writer.writes.last.notes.single['sent'], 'one two three');
      await writer.acknowledge();
      expect(wire.ops('edit').last['text'], 'one two three');
      wire.deliver();
      expect(writer.writes.last.notes, isEmpty);
      await writer.acknowledge();
      expect(File('$path.lock.drafts/saved').existsSync(), isFalse);
    },
  );

  test(
    'a coalesced replacement cannot use the discarded edit’s acknowledgement',
    () async {
      type(store, 'discard');
      vanish(store, wire);
      discard(store);
      wire.happen(const Command.snapshot());
      type(store, 'replace');
      type(store, 'replace + later');
      await writer.acknowledge();
      expect(wire.ops('edit'), isEmpty);
      expect(writer.writes.last.notes.single['draft'], 'replace + later');
      writer.fail(DraftFailure.full);
      expect(await store.flushDrafts(), isFalse);
      expect(wire.ops('edit'), isEmpty);
      store.dispatch(const ReviewDrafts());
      store.retryDrafts();
      await writer.acknowledge();
      expect(wire.ops('edit').single['text'], 'replace');
      expect(
        wire.ops('edit').single['edit_token'],
        writer.writes.last.notes.single['token'],
      );
    },
  );

  test(
    'new committed facts must be durable before releasing the old submission',
    () async {
      type(store, 'mine');
      wire.happen(peer('peer'));
      await writer.acknowledge();
      expect(wire.ops('edit'), isEmpty);
      expect(writer.writes.last.notes.single['committed'], 'peer');
      await writer.acknowledge();
      expect(wire.ops('edit').single['base'], 0);
      expect(store.state.notes[key]?.facts?.text, 'peer');
      await writer.acknowledge();
      await store.close();
      final next = Wire(wire.machine);
      final resumed = Store(
        next,
        clientId: 'next',
        drafts: NoteDrafts(LocalDraftFile(path)),
      );
      addTearDown(resumed.dispose);
      expect(
        next.ops('edit').single['edit_token'],
        wire.ops('edit').single['edit_token'],
      );
    },
  );

  for (final accepted in [false, true]) {
    test(
      'a peer overtakes every write; crash after release, accepted=$accepted',
      () async {
        type(store, 'mine');
        wire.happen(peer('A'));
        await writer.acknowledge();
        final rollback = ReferenceMachine()..handleLine(peer('A').encode());
        wire.happen(peer('B'));
        await writer.acknowledge();
        expect(store.state.notes[key]?.facts?.text, 'BA');
        if (accepted) wire.swallow();

        // Lose the unacknowledged write containing B. With a lost request,
        // also roll the core back to A: that looks exactly like continuity
        // when all the checkpoint remembers is A.
        final closing = store.close();
        writer.fail(DraftFailure.storage);
        await closing;
        final next = Wire(accepted ? wire.machine : rollback);
        final resumed = Store(
          next,
          clientId: 'next',
          drafts: NoteDrafts(LocalDraftFile(path)),
        )..dispatch(const OpenNote('#dev', 'notes'));
        addTearDown(resumed.dispose);
        expect(resumed.draftError, isNull);
        expect(next.ops('edit'), isEmpty);
        expect(resumed.state.notes[key]?.kept, accepted ? isEmpty : ['mine']);
        expect(wire.ops('edit').single['text'], 'mine');
      },
    );
  }

  for (final draft in ['first', 'first and more', null]) {
    test(
      'a withheld write forwards only the surviving draft: $draft',
      () async {
        type(store, 'first');
        vanish(store, wire);
        if (draft == null) {
          discard(store);
        } else if (draft != 'first') {
          type(store, draft);
        }
        await writer.acknowledge();
        await writer.acknowledge();
        expect(wire.ops('edit'), isEmpty);
        wire.happen(const Command.snapshot());
        expect(wire.ops('edit'), isEmpty);
        expect(store.state.notes[key]?.text, draft ?? '');
        expect(File('$path.lock.drafts/saved').existsSync(), draft != null);
        if (draft == null) {
          expect(writer.pending, isNull);
          return;
        }
        await writer.acknowledge();
        expect(wire.ops('edit').single['text'], draft);
        wire.deliverAll();
        await writer.acknowledge();
        wire.happen(const Command.snapshot());
        expect(store.state.docAt(key)?.text, draft);
        expect(wire.ops('edit'), hasLength(1));
      },
    );
  }

  test(
    'local typing waits for a durable submission even after the note returns',
    () async {
      vanish(store, wire);
      type(store, 'local');
      await writer.acknowledge();
      expect(store.unavailableDrafts.single.text, 'local');
      expect(wire.ops('edit'), isEmpty);
      wire.happen(const Command.snapshot());
      expect(wire.ops('edit'), isEmpty);
      writer.fail(DraftFailure.full);
      expect(await store.flushDrafts(), isFalse);
      wire.happen(const Command.snapshot());
      expect(wire.ops('edit'), isEmpty);
      store.dispatch(const ReviewDrafts());
      store.retryDrafts();
      await writer.acknowledge();
      expect(wire.ops('edit').single['text'], 'local');
    },
  );

  test(
    'a failed save waits for manual retry and captures typing during failure',
    () async {
      type(store, 'first');
      final token = writer.writes.single.notes.single['token'];
      writer.fail(DraftFailure.full);
      expect(await store.flushDrafts(), isFalse);
      type(store, 'newer');
      expect(writer.writes, hasLength(1));
      expect(wire.ops('edit'), isEmpty);
      store.dispatch(const ReviewDrafts());
      store.retryDrafts();
      store.retryDrafts();
      expect(writer.writes, hasLength(2));
      expect(writer.writes.last.notes.single['draft'], 'newer');
      expect(wire.ops('edit'), isEmpty);
      await writer.acknowledge();
      expect(wire.ops('edit').single['edit_token'], token);
      expect(wire.ops('edit').single['text'], 'first');
      expect(store.draftError, isNull);
      expect(store.state.notes[key]?.text, 'newer');
    },
  );

  test('a stale checkpoint cannot be retried over another window', () async {
    type(store, 'first');
    writer.fail(DraftFailure.stale);
    expect(await store.flushDrafts(), isFalse);
    store.dispatch(const ReviewDrafts());
    store.retryDrafts();
    expect(store.canRetryDrafts, isFalse);
    expect(writer.writes, hasLength(1));
    expect(wire.ops('edit'), isEmpty);
  });

  test(
    'shutdown drains coalesced typing, releases lock and suppresses late sends',
    () async {
      type(store, 'first');
      type(store, 'last');
      final closing = store.close();
      await writer.acknowledge();
      expect(writer.closed, isFalse);
      await writer.acknowledge();
      await closing;
      expect(writer.closed, isTrue);
      expect(wire.ops('edit'), isEmpty);
      final next = Wire(wire.machine);
      final resumed = Store(
        next,
        clientId: 'b',
        drafts: NoteDrafts.using(DraftWorker(path)),
      );
      expect(await resumed.flushDrafts(), isTrue);
      expect(resumed.state.docAt(key)?.text, 'last');
      await resumed.close();
    },
  );

  test('a stopped core never receives a late acknowledgement', () async {
    type(store, 'first');
    store.dispatch(const CoreStopped('gone'));
    type(store, 'latest');
    await writer.acknowledge();
    await writer.acknowledge();
    expect(wire.ops('edit'), isEmpty);
    expect(writer.writes.last.notes.single['draft'], 'latest');
  });

  test('exit waits for a save and returns to review on failure', () async {
    type(store, 'keep');
    final drain = Completer<void>();
    final hidden = Completer<void>();
    Future<void> hide() async {
      expect(writer.closed, isTrue);
      hidden.complete();
      await wire.close();
      await drain.future;
    }

    final exiting = store.requestExit(closeWindow: hide);
    writer.fail(DraftFailure.permissions);
    expect(await exiting, isFalse);
    expect(hidden.isCompleted, isFalse);
    expect(store.state.dialog, isA<DraftsDialog>());
    expect(writer.closed, isFalse);
    store.retryDrafts();
    final again = store.requestExit(closeWindow: hide);
    expect(hidden.isCompleted, isFalse);
    await writer.acknowledge();
    await Future.any<void>([hidden.future, again]);
    expect(hidden.isCompleted, isTrue);
    expect(store.requestExit(closeWindow: hide), same(again));
    drain.complete();
    expect(await again, isTrue);
    expect(writer.closed, isTrue);
  });

  test(
    'dispose handles a writer close error and an explicit close still reports it',
    () async {
      final failure = StateError('private text');
      writer.closeFailure = failure;
      store.dispose();
      expect(await store.flushDrafts(), isFalse);
      expect(store.draftError, isNot(contains('private text')));
      await expectLater(store.close(), throwsA(same(failure)));
    },
  );

  testWidgets(
    'platform exit is cancelled on failure and waits for the last retry write',
    (tester) async {
      await tester.pumpWidget(LaliaApp(store: store));
      var replies = 0;
      Future<Object?> requestExit() async {
        const channel = SystemChannels.platform;
        final response = await tester.binding.defaultBinaryMessenger
            .handlePlatformMessage(
              channel.name,
              channel.codec.encodeMethodCall(
                const MethodCall('System.requestAppExit'),
              ),
              null,
            );
        replies++;
        return channel.codec.decodeEnvelope(response!);
      }

      type(store, 'first');
      final first = requestExit();
      await tester.pump();
      expect(replies, 0);
      writer.fail(DraftFailure.full);
      await tester.pump();
      expect(await first, {'response': 'cancel'});
      expect(writer.closed, isFalse);
      // The window takes input again.
      await tester.pump();
      await tester.tap(find.text('Retry saving drafts'));
      store.dispatch(const Escape());
      type(store, 'latest');
      final second = requestExit();
      await writer.acknowledge();
      await tester.pump();
      expect(replies, 1);
      expect(writer.closed, isFalse);
      await writer.acknowledge();
      await tester.pump();
      expect(await second, {'response': 'exit'});
      expect(writer.closed, isTrue);
      final next = Store(
        Wire(wire.machine),
        clientId: 'next',
        drafts: NoteDrafts(LocalDraftFile(path)),
      );
      addTearDown(next.dispose);
      expect(next.state.docAt(key)?.text, 'latest');
    },
  );

  test(
    'worker retries a failed preparation and restores before an early open',
    () async {
      await store.close();
      Store start(Wire connection) => Store(
        connection,
        clientId: 'worker',
        drafts: NoteDrafts.using(DraftWorker(path)),
      )..dispatch(const OpenNote('#dev', 'notes'));
      wire.hold = false;
      final first = start(wire);
      expect(await first.flushDrafts(), isTrue);
      wire.hold = true;
      final obstruction = Directory('$path.lock.drafts/next')..createSync();
      type(first, 'one');
      expect(await first.flushDrafts(), isFalse);
      expect(wire.ops('edit'), isEmpty);
      obstruction.deleteSync();
      type(first, 'one two');
      first.dispatch(const ReviewDrafts());
      first.retryDrafts();
      expect(await first.flushDrafts(), isTrue);
      expect(wire.ops('edit').single['text'], 'one');
      await first.close();
      final next = start(Wire(wire.machine));
      expect(await next.flushDrafts(), isTrue);
      expect(next.state.notes[key]?.open, isTrue);
      expect(next.state.docAt(key)?.text, 'one two');
      await next.close();
    },
  );

  test(
    'worker quarantine keeps typing made while the file is moving',
    () async {
      type(store, 'before');
      await writer.acknowledge();
      await store.close();
      final saved = File('$path.lock.drafts/saved');
      saved.writeAsBytesSync([0xff]);
      wire = Wire(wire.machine);
      final next = Store(
        wire,
        clientId: 'worker',
        drafts: NoteDrafts.using(DraftWorker(path)),
      )..dispatch(const OpenNote('#dev', 'notes'));
      expect(await next.flushDrafts(), isFalse);
      expect(next.canSetAside, isTrue);
      type(next, 'one');
      next.dispatch(const ReviewDrafts());
      next.setDraftsAside();
      next.dispatch(const Escape());
      type(next, 'two');
      expect(await next.flushDrafts(), isTrue);
      expect(File(next.draftBackup!).readAsBytesSync(), [0xff]);
      expect(next.state.notes[key]?.text, 'two');
      expect(next.state.notes[key]?.stuck, isTrue);
      expect(wire.ops('edit'), isEmpty);
      await next.close();
    },
  );
}
