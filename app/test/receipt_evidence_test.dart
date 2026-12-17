// Evidence which is valid only in the receipt, or only in the newest view.
import 'package:flutter_test/flutter_test.dart';
import 'package:hegeltest_flutter/hegeltest_flutter.dart';
import 'package:lalia/core/links.dart';
import 'package:lalia/core/protocol.dart';
import 'package:lalia/ui/model.dart';
import 'package:lalia/ui/notes_sync.dart';

import 'overtaken_test.dart' show chat, ignored, overtake, paired, word;
import 'support/hegel.dart';
import 'support/invariants.dart';
import 'support/shared_peer.dart';
import 'support/sim.dart';

void main() {
  property('an overtaken token refusal never resubmits the accepted edit', (
    tc,
  ) {
    final sim = Sim()..run(const OpenNote(chat, 'notes'));
    final key = noteLink(chat, 'notes');
    final text = word(tc);
    sim.fire(NoteInput(key, Typed(text, text.length, text.length)));
    final edit = sim.sent('edit');
    final first = sim.take();
    // The original answer was lost. A transport retry carries the same
    // token and sequence, but the refusal may lack the document.
    final duplicate = sim.machine.handleLine(edit.command.encode(edit.seq));
    expect(duplicate.errorKind, 'edit_token');
    final proof = tc.draw(booleans());
    final later = '$text!';
    sim.fire(NoteInput(key, Typed(later, later.length, later.length)));
    final latest = 'peer $text';
    sim.run(
      Inject(
        Command.edit(
          chat: chat,
          id: 'notes',
          base: first.docs!
              .singleWhere((d) => d.chat == chat && d.id == 'notes')
              .revision,
          text: latest,
          editToken: 'another-writer',
        ),
      ),
    );
    expect(sim.s.docAt(key)?.lastEdit, 'another-writer');
    sim.inFlight.add(
      proof
          ? duplicate
          : Snapshot.fromJson({...duplicate.toJson(), 'docs': []}),
    );
    overtake(
      tc,
      sim,
      edit,
      () => sim.machine.handle({'op': 'snapshot'}),
      () {
        expect(sim.s.notes[key]?.sent?.seq, edit.seq);
      },
      refusal: duplicate.error,
    );
    final note = sim.s.notes[key]!;
    expect(note.base, latest);
    expect(note.text, proof ? '$latest!' : latest);
    expect(note.kept, [if (!proof) later]);
    expect(note.problem, isNull);
    ignored(sim, first);
    sim.deliverAll();
    sim.fire(NoteInput(key, const SendAgain()));
    expect(sim.effects, isEmpty);
    expect(sim.s.docAt(key)?.text, proof ? '$latest!' : latest);
    checkSharedSettled(sim.s, 'duplicate ${edit.seq}');
  }, testCases: 20);

  property(
    'a window moving past an overtaken post neither restores nor previews it',
    (tc) {
      final limit = tc.draw(integers(min: 1, max: 6));
      final sim = Sim()
        ..run(const SelectChat(chat))
        ..run(Inject(Command.subscribe(limit: limit)))
        ..type(chat, '${word(tc)} https://example.org/')
        ..fire(const Submit(chat));
      final post = sim.sent('submit');
      final receipt = sim.take();
      expect(receipt.seq, post.seq);
      expect(receipt.rows.single.id, post.command.args['id']);
      final later = tc.draw(booleans()) ? word(tc) : '';
      sim.type(chat, later);
      for (var i = 0; i < limit; i++) {
        sim.receive(chat, 'later-$i', word(tc));
      }
      final newest = sim.s.core;
      expect(sim.rows(chat), hasLength(limit));
      expect(
        sim.rows(chat).map((r) => r.id),
        isNot(contains(post.command.args['id'])),
      );
      expect(sim.s.pending.keys, [post.seq]);
      sim.fire(CoreSnapshot(receipt));
      expect(sim.effects, isEmpty);
      expect(sim.s.core, same(newest));
      expect(sim.conv(chat).draft, later);
      expect(sim.conv(chat).otherDrafts, isEmpty);
      expect(sim.s.pending, isEmpty);
      ignored(sim, receipt);
    },
    testCases: 16,
  );

  property(
    'an unreadable calendar receipt needs fresh evidence of the saved reply',
    (tc) {
      final peer = SharedPeer(acceptWrites: true);
      final sim = paired(peer);
      sim.fire(ShowCalendar(chat, time: sim.calendarTime));
      final view = sim.showing<CalendarDialog>();
      final row = sim.s.core.calendar!.last;
      final reply = CalendarAction.rsvp(row, tc.draw(sampled(Rsvp.values)));
      sim.fire(Schedule(view, reply));
      final write = sim.sent('calendar');
      final receipt = sim.take();
      expect(receipt.seq, write.seq);
      final hideReceipt = tc.draw(booleans());
      final missing = Snapshot.fromJson({...receipt.toJson(), 'calendar': []});
      if (!hideReceipt) sim.fire(CoreSnapshot(peer.push({'calendar': []})));
      final first = hideReceipt ? missing : receipt;
      sim.fire(CoreSnapshot(first));
      expect(sim.s.calendarRequest?.error, 'unconfirmed');
      sim.fire(Schedule(view, reply));
      expect(sim.effects, isEmpty);
      ignored(sim, first);
      final latest = tc.draw(sampled(['saved', 'missing', 'storage']));
      sim.fire(
        CoreSnapshot(
          peer.push(switch (latest) {
            'missing' => {'calendar': []},
            'storage' => {'calendar_error': 'storage'},
            _ => {},
          }),
        ),
      );
      ignored(sim, first);
      expect(sim.s.calendarRequest?.seq, write.seq);
      expect(
        sim.s.calendarRequest?.error,
        latest == 'saved' ? null : 'unconfirmed',
      );
      expect(sim.inFlight, isEmpty);
      checkSharedSettled(sim.s, latest);
    },
    testCases: 32,
  );

  property('an overtaken worker completion cannot strand an idle folder', (tc) {
    final peer = SharedPeer();
    final sim = paired(peer)
      ..run(const AttachFile(chat))
      ..run(const BrowseLibrary());
    LibraryDialog browser() => sim.showing<LibraryDialog>();
    final choose = LibraryAct(
      browser(),
      const LibraryChoose(SharedPeer.folder),
    );
    final measure = tc.draw(booleans());
    if (measure) {
      sim.run(choose);
      sim.fire(
        LibraryAct(
          browser(),
          LibraryMeasure(sim.s.core.library!.page!, SharedPeer.filename, chat),
        ),
      );
    } else {
      sim.fire(choose);
    }
    final work = sim.sent('library');
    expect(sim.inFlight.first.seq, work.seq);
    sim.deliver();
    expect(browser().sent, isNull);
    expect(browser().pending, isNotNull);
    expect(sim.s.core.library!.busy, measure ? 'measuring' : 'scanning');
    final completion = sim.take();
    expect(completion.seq, isNull);
    final count = tc.draw(integers(min: 1, max: 4));
    for (var i = 0; i < count; i++) {
      sim.run(const Inject(Command.snapshot()));
    }
    expect(sim.s.core.rev, greaterThan(completion.rev));
    expect(sim.s.core.library!.busy, isNull);
    ignored(sim, completion);
    expect(browser().pending, isNull, reason: 'idle after ${work.seq}');
    expect(browser().review, isNull, reason: 'no proof of measurement');
    final next = measure ? const LibraryCancel() : const LibraryRefresh();
    sim.fire(LibraryAct(browser(), next));
    expect(sim.sent('library').command.args, {'action': next.toJson()});
    sim.deliverAll();
    checkSharedSettled(sim.s, 'next action after ${work.seq}');
  }, testCases: 8);

  for (final adjacent in [true, false]) {
    property(
      'overtaken measurement ${adjacent ? 'proves a review, never consent' : 'rejects ambiguous evidence'}',
      (tc) {
        final peer = SharedPeer(acceptWrites: true);
        final target = tc.draw(sampled([chat, '#general', '@mira']));
        final sim = paired(peer)
          ..run(SelectChat(target))
          ..run(AttachFile(target))
          ..run(const BrowseLibrary());
        LibraryDialog browser() => sim.showing<LibraryDialog>();
        sim.run(LibraryAct(browser(), const LibraryChoose(SharedPeer.folder)));
        final page = sim.s.core.library!.page!;
        final measure = LibraryMeasure(page, SharedPeer.filename, target);
        sim.fire(LibraryAct(browser(), measure));
        final send = sim.sent('library');
        final busy = sim.take();
        final ready = sim.take();
        expect(busy.seq, send.seq);
        expect(busy.library!.busy, 'measuring');
        expect(busy.library!.review, isNull);
        expect(ready.rev, busy.rev + 1);
        expect(ready.seq, isNull);
        final pageBody = ready.library!.toJson()['page'];
        if (pageBody is! Map<String, Object?>) fail('Missing measured page');
        final id = ready.library!.review!.id;
        final fault = adjacent
            ? 'none'
            : tc.draw(
                sampled([
                  'gap',
                  'command',
                  'error',
                  'changed page',
                  'no transition',
                  'echo',
                ]),
              );
        final receipt = Snapshot.fromJson({
          ...busy.toJson(),
          'library': {
            ...busy.library!.toJson(),
            if (fault == 'no transition') 'busy': null,
            if (fault == 'echo') 'review': ready.library!.toJson()['review'],
          },
        });
        final completion = Snapshot.fromJson({
          ...ready.toJson(),
          if (fault == 'gap')
            'rev': ready.rev + tc.draw(integers(min: 1, max: 10)),
          if (fault == 'command') 'seq': send.seq + 1,
          if (fault == 'error') 'error': 'file_changed',
          if (fault == 'changed page')
            'library': {
              ...ready.library!.toJson(),
              'page': {...pageBody, 'revision': page.revision + 1},
            },
        });
        sim.fire(CoreSnapshot(completion));
        expect(browser().sent, send.seq);
        expect(browser().review, isNull);
        final confirm = LibraryConfirm(id);
        sim.fire(LibraryAct(browser(), confirm));
        expect(sim.effects, isEmpty);
        sim.fire(CoreSnapshot(receipt));
        expect(sim.effects, isEmpty);
        expect(sim.s.core, same(completion));
        expect(browser().pending, isNull);
        expect(browser().review?.id, adjacent ? id : null, reason: fault);
        ignored(sim, receipt);
        ignored(sim, completion);
        sim.fire(LibraryAct(browser(), confirm));
        if (adjacent) {
          final offer = sim.sent('library');
          expect(offer.command.args, {'action': confirm.toJson()});
          expect(sim.s.offering, {offer.seq});
          sim.fire(LibraryAct(browser(), confirm));
          expect(sim.effects, isEmpty);
        } else {
          expect(sim.effects, isEmpty, reason: fault);
          expect(browser().problem, isNotEmpty);
          expect(browser().allows(sim.s, const LibraryCancel()), isTrue);
        }
      },
      testCases: adjacent ? 3 : 18,
    );
  }
}
