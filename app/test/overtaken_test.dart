// Revisions order views, not receipts. Drive each kind of wait deliberately:
// reaching the right confirmation by chance in the mixed walk is unlikely.
import 'package:flutter_test/flutter_test.dart';
import 'package:hegeltest_flutter/hegeltest_flutter.dart';
import 'package:lalia/core/links.dart';
import 'package:lalia/core/protocol.dart';
import 'package:lalia/ui/model.dart';
import 'package:lalia/ui/notes_sync.dart';

import 'support/catalog.dart' show book;
import 'support/hegel.dart';
import 'support/invariants.dart';
import 'support/scripted_peer.dart';
import 'support/shared_peer.dart';
import 'support/sim.dart';

const chat = '#dev';

String word(TestCase tc) =>
    tc.draw(sampled(['a', 'تخطيط', '🎶', '会議'])) *
    tc.draw(integers(min: 1, max: 8));

void ignored(Sim sim, Snapshot answer) {
  final before = sim.json;
  final core = sim.s.core;
  final queued = [...sim.inFlight];
  sim.fire(CoreSnapshot(answer));
  expect(sim.effects, isEmpty);
  expect(sim.inFlight, queued);
  expect(sim.s.core, same(core));
  expect(sim.json, before, reason: 'unexpected effect of seq ${answer.seq}');
}

/// Select by the emitted command, never a wait slot. An unrelated answer
/// and one or more pushes can each arrive first. Check the wait after each
/// delivery and replay the receipt while any follow-up is still in flight.
List<Effect> overtake(
  TestCase tc,
  Sim sim,
  SendCommand sent,
  Snapshot Function() push,
  void Function() waiting, {
  String? refusal,
  bool closesFolder = false,
}) {
  final receipt = sim.inFlight.singleWhere((s) => s.seq == sent.seq);
  expect(receipt.error, refusal, reason: sent.command.op);
  waiting();
  sim.fire(const Inject(Command.snapshot()));
  final other = sim.sent('snapshot');
  final n = tc.draw(integers(min: 1, max: 4));
  final at = tc.draw(integers(min: 0, max: n));
  for (var i = 0; i <= n; ++i) {
    if (i == at) {
      sim.deliver(sim.inFlight.indexWhere((s) => s.seq == other.seq));
    } else {
      final fresh = push();
      expect(fresh.seq, isNull);
      expect(fresh.rev, greaterThan(receipt.rev));
      sim.fire(CoreSnapshot(fresh));
    }
    waiting();
  }
  final latest = sim.s.core;
  expect(latest.rev, greaterThan(receipt.rev));
  // Same sequence from another pair cannot answer this question.
  final endpoint = tc.draw(sampled(['local_endpoint', 'remote_endpoint']));
  ignored(sim, Snapshot.fromJson({...receipt.toJson(), endpoint: 'ef' * 32}));
  waiting();
  sim.deliver(sim.inFlight.indexOf(receipt));
  expect(
    sim.s.core.toJson(),
    (closesFolder ? latest.forgetFolder : latest).toJson(),
  );
  final effects = sim.effects;
  ignored(sim, receipt);
  return effects;
}

/// Refuse without applying the command to the reference machine. Subsequent
/// pushes must describe the real, unchanged state, not a successful write
/// with an error pasted over it.
Sim paired(SharedPeer peer, {String? reject, String? code}) => Sim(
  answers: (command, seq) {
    if (command.op != reject) return peer.answers(command, seq);
    final unchanged = peer.answers(const Command.snapshot(), seq).single;
    return [
      Snapshot.fromJson({
        ...unchanged.toJson(),
        'error': code,
        'error_kind': code,
      }),
    ];
  },
)..run(const SelectChat(chat));

void main() {
  property('overtaken post fetches once or restores beside later typing', (tc) {
    final peer = SharedPeer();
    final refused = tc.draw(booleans());
    final sim = paired(
      peer,
      reject: refused ? 'submit' : null,
      code: 'offline',
    );
    final text = '${word(tc)} https://example.org/';
    sim.type(chat, text);
    sim.fire(const Submit(chat));
    final post = sim.sent('submit');
    final later = word(tc);
    sim.fire(DraftChanged(chat, later, later.length, later.length));
    final effects = overtake(tc, sim, post, peer.push, () {
      expect(sim.s.pending.keys, [post.seq]);
      expect(sim.conv(chat).draft, later);
      expect(sim.conv(chat).otherDrafts, isEmpty);
    }, refusal: refused ? 'offline' : null);
    expect(sim.s.pending, isEmpty);
    expect(sim.conv(chat).draft, later);
    expect(sim.conv(chat).otherDrafts.map((d) => d.text), [if (refused) text]);
    if (refused) {
      expect(sim.s.lastError, 'offline');
      expect(effects, isEmpty);
    } else {
      final fetch = effects.whereType<FetchPreview>().single;
      expect(fetch.id, post.command.args['id']);
      expect(fetch.url, 'https://example.org/');
      expect(sim.rows(chat).single.text, text);
    }
  }, testCases: 20);

  property('overtaken preview and reaction settle in either order', (tc) {
    final peer = SharedPeer();
    final reject = tc.draw(sampled([null, 'preview', 'react']));
    final sim = paired(peer, reject: reject, code: 'offline');
    final card = LinkPreview('https://example.org/', word(tc), '');
    sim.type(chat, card.url);
    sim.run(const Submit(chat));
    final id = sim.rows(chat).single.id;
    sim.fire(Inject(Command.preview(chat, id, card)));
    final preview = sim.sent('preview');
    final emoji = tc.draw(sampled(['👍', '❤️']));
    sim.fire(ToggleReaction(chat, id, emoji));
    final reaction = sim.sent('react');
    final pending = [preview, reaction];
    void check() {
      expect(sim.s.previewing, {if (pending.contains(preview)) preview.seq});
      expect(sim.s.reacting.keys, [
        if (pending.contains(reaction)) reaction.seq,
      ]);
    }

    while (pending.isNotEmpty) {
      final send = tc.draw(sampled(pending));
      final effects = overtake(
        tc,
        sim,
        send,
        peer.push,
        check,
        refusal: reject == send.command.op ? 'offline' : null,
      );
      expect(effects, isEmpty);
      if (send == reaction && reject == 'react') {
        expect(sim.s.lastError, 'offline');
      }
      if (send == preview && reject == 'preview') {
        expect(sim.s.lastError, isNull);
      }
      pending.remove(send);
      check();
    }
    expect(sim.s.reacted(chat, id, emoji), reject != 'react');
    expect(
      sim.s.row(chat, id)?.preview?.title,
      reject == 'preview' ? null : card.title,
    );
  }, testCases: 24);

  property('overtaken selection releases the next position', (tc) {
    final peer = SharedPeer();
    final sim = paired(peer);
    final key = noteLink(chat, 'notes');
    sim.fire(const OpenNote(chat, 'notes', beside: true));
    final mark = sim.sent('doc_selection');
    sim.fire(CloseItem(key));
    final effects = overtake(tc, sim, mark, peer.push, () {
      expect(sim.s.marks[key]?.seq, mark.seq);
    });
    final next = effects.whereType<SendCommand>().single;
    expect(next.command.op, 'doc_selection');
    expect(next.command.args['anchor'], isNull);
    expect(next.command.args['head'], isNull);
    expect(sim.s.marks[key]?.seq, next.seq);
    sim.deliverAll();
    expect(sim.s.marks[key]?.seq, isNull);
  }, testCases: 12);

  property('overtaken note edit reconciles new typing with the newest doc', (
    tc,
  ) {
    final peer = SharedPeer();
    final refused = tc.draw(booleans());
    final sim = paired(peer, reject: refused ? 'edit' : null, code: 'storage');
    final key = noteLink(chat, 'notes');
    sim.run(const OpenNote(chat, 'notes'));
    final text = word(tc);
    sim.fire(NoteInput(key, Typed(text, text.length, text.length)));
    final edit = sim.sent('edit');
    final later = '$text!';
    sim.fire(NoteInput(key, Typed(later, later.length, later.length)));
    final prefix = refused ? '' : 'peer ';
    if (!refused) {
      sim.fire(
        Inject(
          Command.edited(
            chat: chat,
            id: 'notes',
            author: 'mira',
            at: 0,
            delete: 0,
            insert: prefix,
          ),
        ),
      );
      sim.deliver(1);
    }
    final effects = overtake(tc, sim, edit, peer.push, () {
      expect(sim.s.notes[key]?.sent?.seq, edit.seq);
      expect(sim.s.notes[key]?.text, later);
    }, refusal: refused ? 'storage' : null);
    final note = sim.s.notes[key]!;
    expect(note.text, '$prefix$later');
    expect(note.base, refused ? '' : '$prefix$text');
    if (refused) {
      expect(note.problem?.kind, 'storage');
      expect(note.sent, isNull);
      expect(effects, isEmpty);
      expect(sim.s.lastError, isNull);
    } else {
      final next = effects.whereType<SendCommand>().single;
      expect(next.command.op, 'edit');
      expect(next.command.args['text'], '$prefix$later');
      expect(note.sent?.seq, next.seq);
      sim.deliverAll();
      expect(sim.s.docAt(key)?.text, '$prefix$later');
    }
    checkSharedSettled(sim.s, 'edit ${edit.seq}');
  }, testCases: 24);

  property('stopped core ignores every answer to a retained note edit', (tc) {
    final peer = SharedPeer();
    final sim = paired(peer)..run(const OpenNote(chat, 'notes'));
    final key = noteLink(chat, 'notes');
    final text = word(tc);
    sim.fire(NoteInput(key, Typed(text, text.length, text.length)));
    final edit = sim.sent('edit');
    final answer = sim.take();
    if (tc.draw(booleans())) sim.fire(CoreSnapshot(peer.push()));
    sim.fire(const CoreStopped('lost connection'));
    expect(sim.s.notes[key]?.sent?.seq, edit.seq);
    ignored(sim, answer);
    expect(sim.s.notes[key]?.text, text);
    expect(sim.s.notes[key]?.sent?.seq, edit.seq);
  }, testCases: 10);

  test('a stopped core releases the unanswered note selection', () {
    final sim = paired(SharedPeer())
      ..fire(const OpenNote(chat, 'notes', beside: true));
    final mark = sim.sent('doc_selection');
    final answer = sim.take();
    expect(answer.seq, mark.seq);
    sim.fire(const CoreStopped('lost connection'));
    checkSharedSettled(sim.s, 'selection ${mark.seq}');
    ignored(sim, answer);
  });

  property('a stop releases a catalog write without consuming its draft', (tc) {
    final sim = paired(SharedPeer(acceptWrites: tc.draw(booleans())))
      ..run(const ShowFiles(chat))
      ..run(const ShowCatalog(chat));
    CatalogDialog catalog() => sim.showing<CatalogDialog>();
    sim.fire(StartListing(catalog()));
    sim.fire(ReviewListing(catalog(), book));
    final draft = sim.s.catalogDrafts[chat]!;
    sim.fire(ConfirmListing(catalog()));
    final publish = sim.sent('catalog');
    final answer = sim.take();
    if (tc.draw(booleans())) sim.fire(const Escape());
    sim.fire(const CoreStopped('lost connection'));
    checkSharedSettled(sim.s, 'publish ${publish.seq}');
    expect(sim.s.catalogDrafts[chat], same(draft));
    expect(sim.s.catalogNotice, contains('Could not confirm'));
    ignored(sim, answer);
  });

  property('overtaken export opens only the requested, successful copy', (tc) {
    const file = (chat: chat, sender: 'mira', id: 'case');
    final peer = SharedPeer();
    final refused = tc.draw(booleans());
    final open = tc.draw(booleans());
    final sim = paired(peer)
      ..run(Inject(Command.fileOffer(size: 17)))
      ..run(const FileAct(file, 'download'))
      ..run(Inject(Command.fileProgress(bytes: 17)));
    final path = '/home/me/${word(tc)}.zip';
    sim.fire(FileAct(file, open ? 'open' : 'export'));
    sim.fire(ExportPath(path));
    sim.fire(const ConfirmExport());
    final copy = sim.sent('file');
    expect(copy.command.args['action'], containsPair('path', path));
    if (refused) {
      // Export has no effect on the core's cards or rows.
      sim.inFlight.add(
        Snapshot.fromJson({
          ...sim.take().toJson(),
          'error': 'destination_exists',
          'file_error': 'destination_exists',
        }),
      );
    }
    final effects = overtake(tc, sim, copy, peer.push, () {
      expect(sim.s.filing.keys, [copy.seq]);
      expect(sim.showing<FileExportDialog>().sent, copy.seq);
      expect(sim.s.diskBusy, isTrue);
    }, refusal: refused ? 'destination_exists' : null);
    expect(sim.s.filing, isEmpty);
    expect(sim.s.diskBusy, isFalse);
    expect(effects.whereType<OpenFile>().map((e) => e.path), [
      if (open && !refused) path,
    ]);
    if (refused) {
      final d = sim.showing<FileExportDialog>();
      expect(d.refused, contains('already a file'));
      expect(d.path, path);
      expect(d.sent, isNull);
    } else {
      expect(sim.s.dialog, isNull);
    }
  }, testCases: 20);

  property('overtaken stop and offer release only their own wait', (tc) {
    final peer = ScriptedPeer()..offerChats = [chat];
    final sim = Sim(answers: (c, seq) => [peer.receive(c, seq)])
      ..run(const SelectChat(chat))
      ..run(const AttachFile(chat));
    final path = '/home/me/${word(tc)}.zip';
    sim.fire(OfferPath(path));
    sim.fire(const ConfirmOffer());
    final offer = sim.sent('file');
    sim.deliver(); // Progress, not an answer.
    expect(sim.s.core.filePending?.seq, offer.seq);
    final tooLate = tc.draw(booleans());
    if (tooLate) peer.finishing();
    sim.fire(StopFileWork(offer.seq));
    final stop = sim.sent('file');
    expect(stop.command.args['action'], {
      'op': 'cancel_pending',
      'seq': offer.seq,
    });
    overtake(tc, sim, stop, peer.quiet, () {
      expect(sim.s.stopping, {stop.seq: offer.seq});
      expect(sim.s.offering, {offer.seq});
    }, refusal: tooLate ? 'stale_pending' : null);
    expect(sim.s.stopping, isEmpty);
    if (tooLate) expect(sim.s.lastError, contains('too late'));
    sim.inFlight.add(tooLate ? peer.offered() : peer.refused('file_cancelled'));
    overtake(tc, sim, offer, peer.quiet, () {
      expect(sim.s.offering, {offer.seq});
      expect(sim.showing<FileOfferDialog>().sent, offer.seq);
    }, refusal: tooLate ? null : 'file_cancelled');
    expect(sim.s.diskBusy, isFalse);
    if (tooLate) {
      expect(sim.s.dialog, isNull);
      expect(sim.s.core.files!.single.id, peer.asked.first.action['id']);
    } else {
      final d = sim.showing<FileOfferDialog>();
      expect(d.path, path);
      expect(d.refused, contains('not shared'));
      expect(d.sent, isNull);
    }
    checkSharedSettled(sim.s, 'offer ${offer.seq}');
  }, testCases: 20);

  property(
    'overtaken library scan, measurement, offer and close are distinct',
    (tc) {
      final code = tc.draw(
        sampled([null, 'file_busy', 'file_changed', 'stale_review']),
      );
      final peer = SharedPeer(
        acceptWrites: code == null,
        libraryRefusal: code ?? 'file_busy',
      );
      final sim = paired(peer)
        ..run(const AttachFile(chat))
        ..run(const BrowseLibrary());
      LibraryDialog browser() => sim.showing<LibraryDialog>();
      SendCommand ask(LibraryAction action) {
        sim.fire(LibraryAct(browser(), action));
        final send = sim.sent('library');
        expect(send.command.args, {'action': action.toJson()});
        return send;
      }

      void finishWorker(LibraryAction action) {
        final send = ask(action);
        // The unsequenced completion is already available to the transport.
        sim.deliver(1);
        overtake(tc, sim, send, peer.push, () {
          expect(sim.s.browsing, {send.seq});
          expect(browser().sent, send.seq);
          expect(browser().pending, same(action));
        });
        expect(browser().pending, isNull);
        expect(sim.s.browsing, isEmpty);
        expect(sim.s.core.library?.busy, isNull);
      }

      finishWorker(const LibraryChoose(SharedPeer.folder));
      final page = sim.s.core.library!.page!;
      expect(
        page.entries.nonNulls.map((e) => e.name),
        contains(SharedPeer.filename),
      );
      final measure = LibraryMeasure(page, SharedPeer.filename, chat);
      finishWorker(measure);
      // Intervening revisions separate the busy receipt from the review.
      expect(browser().review, isNull);
      expect(browser().problem, isNotEmpty);
      final stale = sim.s.core.library!.review!;
      sim.fire(LibraryAct(browser(), LibraryConfirm(stale.id)));
      expect(sim.effects, isEmpty);
      ask(const LibraryCancel());
      sim.deliverAll();
      ask(measure);
      sim.deliverAll();
      final review = browser().review!;
      expect(review.id, isNot(stale.id));
      final confirm = ask(LibraryConfirm(review.id));
      final effects = overtake(
        tc,
        sim,
        confirm,
        peer.push,
        () {
          expect(sim.s.browsing, {confirm.seq});
          expect(sim.s.offering, {confirm.seq});
          expect(browser().sent, confirm.seq);
          expect(sim.s.diskBusy, isTrue);
        },
        refusal: code,
        closesFolder: code == null,
      );
      expect(sim.s.diskBusy, code == null);
      expect(sim.s.offering, isEmpty);
      final SendCommand close;
      if (code == null) {
        expect(sim.s.dialog, isNull);
        close = effects.whereType<SendCommand>().single;
      } else {
        expect(effects, isEmpty);
        expect(browser().problem, isNotEmpty);
        expect(browser().review?.id, code == 'file_busy' ? review.id : null);
        expect(browser().sent, isNull);
        sim.fire(const Escape());
        close = sim.sent('library');
      }
      expect(close.command.args, {
        'action': {'op': 'close'},
      });
      if (code == null) {
        expect(sim.s.core.filePending?.seq, confirm.seq);
        sim.fire(CoreSnapshot(peer.push({'file_pending': null})));
        expect(sim.s.diskBusy, isFalse);
      }
      overtake(tc, sim, close, peer.push, () {
        expect(sim.s.browsing, {close.seq});
        expect(sim.s.core.library?.page, isNull);
        expect(sim.s.diskBusy, isFalse);
      });
      checkSharedSettled(sim.s, 'close ${close.seq}');
      expect(sim.s.canChooseFolder(chat), isTrue);
      expect(sim.s.diskBusy, isFalse);
    },
    testCases: 24,
  );

  property(
    'overtaken catalog browse and publication retain the exact draft',
    (tc) {
      final code = tc.draw(
        sampled([null, 'catalog_full', 'unknown_listing', 'storage']),
      );
      final peer = SharedPeer(
        acceptWrites: code == null,
        catalogRefusal: code ?? 'storage',
      );
      final sim = paired(peer)
        ..run(const ShowFiles(chat))
        ..fire(const ShowCatalog(chat));
      CatalogDialog catalog() => sim.showing<CatalogDialog>();
      final browse = sim.sent('catalog');
      overtake(tc, sim, browse, peer.push, () {
        expect(catalog().sent, browse.seq);
      });
      expect(catalog().page(sim.s)?.chat, chat);
      sim.fire(StartListing(catalog()));
      sim.fire(ReviewListing(catalog(), book));
      final draft = sim.s.catalogDrafts[chat]!;
      sim.fire(ConfirmListing(catalog()));
      final publish = sim.sent('catalog');
      expect(publish.command.args['action'], containsPair('id', draft.id));
      final close = tc.draw(booleans());
      if (close) sim.fire(const Escape());
      final lost = tc.draw(booleans());
      if (lost) sim.fire(CoreSnapshot(peer.push({'catalog': null})));
      overtake(tc, sim, publish, peer.push, () {
        expect(sim.s.catalogDrafts[chat], same(draft));
        if (lost) {
          expect(sim.s.catalogNotice, contains('Could not confirm'));
          expect(sim.s.catalogWaiting, isNull);
        } else {
          expect(
            close ? sim.s.catalogWaiting?.sent : catalog().sent,
            publish.seq,
          );
        }
      }, refusal: code);
      if (lost) {
        expect(sim.s.catalogNotice, contains('Check the list'));
        expect(sim.s.catalogNotice, isNot(contains('Could not confirm')));
      } else if (code != null) {
        expect(close ? sim.s.lastError : catalog().error, isNotEmpty);
      }
      sim.deliverAll();
      expect(
        sim.s.catalogDrafts[chat],
        lost || code != null ? same(draft) : isNull,
      );
      checkSharedSettled(sim.s, 'publish ${publish.seq}');
    },
    testCases: 24,
  );

  property('an overtaken calendar write finishes only once', (tc) {
    final peer = SharedPeer(acceptWrites: true);
    final sim = paired(peer);
    sim.fire(ShowCalendar(chat, time: sim.calendarTime));
    final view = sim.showing<CalendarDialog>();
    final row = sim.s.core.calendar!.last;
    final action = CalendarAction.rsvp(row, tc.draw(sampled(Rsvp.values)));
    sim.fire(Schedule(view, action));
    final write = sim.sent('calendar');
    overtake(tc, sim, write, peer.push, () {
      expect(sim.s.calendarRequest?.seq, write.seq);
      expect(sim.s.calendarRequest?.done, isFalse);
    });
    expect(sim.s.calendarRequest?.done, isTrue);
    expect(sim.s.calendarRequest?.error, isNull);
    expect(sim.s.core.calendar!.last.rsvp, action.response!.name);
    checkSharedSettled(sim.s, 'write ${write.seq}');
  }, testCases: 16);
}
