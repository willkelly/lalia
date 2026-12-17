import 'package:flutter_test/flutter_test.dart';
import 'package:lalia/core/links.dart';
import 'package:lalia/core/protocol.dart';
import 'package:lalia/ui/model.dart';
import 'package:lalia/ui/notes_sync.dart';

import 'support/catalog.dart' show book;
import 'support/shared_peer.dart';
import 'support/sim.dart';

void main() {
  const chat = '#dev';

  test('an overtaken post, preview and reaction settle exactly once', () {
    const card = LinkPreview('https://example.org/', 'Example', '');
    final sim = Sim()
      ..run(const SelectChat(chat))
      ..type(chat, card.url)
      ..fire(const Submit(chat));
    final post = sim.take();
    final id = sim.s.pending.values.single.id;
    sim.type(chat, 'more typing');
    sim.run(const Inject(Command.snapshot()));
    sim.fire(CoreSnapshot(post));
    expect(sim.s.pending, isEmpty);
    expect(sim.effects.whereType<FetchPreview>(), hasLength(1));
    sim.fire(CoreSnapshot(post));
    expect(sim.effects, isEmpty);
    sim.fire(Inject(Command.preview(chat, id, card)));
    sim.fire(ToggleReaction(chat, id, '👍'));
    expect(sim.s.previewing, hasLength(1));
    expect(sim.s.reacting, hasLength(1));
    sim.fire(const Inject(Command.snapshot()));
    sim.deliver(2);
    final newest = sim.s.core;
    sim.deliver(1);
    expect(sim.s.previewing, hasLength(1));
    expect(sim.s.reacting, isEmpty);
    sim.deliver();
    expect(sim.s.previewing, isEmpty);
    expect(sim.s.core, same(newest));
    expect(sim.conv(chat).draft, 'more typing');
  });

  test('a post outside the new window stays sent without fetching links', () {
    final sim = Sim()
      ..run(const SelectChat(chat))
      ..type(chat, 'https://example.org/')
      ..fire(const Submit(chat));
    final receipt = sim.take();
    sim.type(chat, 'a new draft');
    sim.fire(
      CoreSnapshot(
        Snapshot.fromJson({
          ...receipt.toJson(),
          'rev': receipt.rev + 1,
          'seq': null,
          'rows': [],
        }),
      ),
    );
    sim.fire(
      CoreSnapshot(
        Snapshot.fromJson({
          ...receipt.toJson(),
          'remote_endpoint': 'different',
        }),
      ),
    );
    expect(sim.s.pending, hasLength(1));
    sim.fire(CoreSnapshot(receipt));
    expect(sim.s.pending, isEmpty);
    expect(sim.conv(chat).otherDrafts, isEmpty);
    expect(sim.conv(chat).draft, 'a new draft');
    expect(sim.effects.whereType<FetchPreview>(), isEmpty);
  });

  test('a duplicate-token receipt proves the edit before a newer writer', () {
    final key = noteLink(chat, 'notes');
    final sim = Sim()..run(const OpenNote(chat, 'notes'));
    sim.fire(NoteInput(key, const Typed('sent', 4, 4)));
    final first = sim.take();
    final sent = sim.s.notes[key]!.sent!;
    sim.fire(
      Inject(
        Command.edit(
          chat: chat,
          id: 'notes',
          base: sent.base,
          text: sent.text,
          editToken: sent.token,
        ),
      ),
    );
    final duplicate = sim.take();
    expect(duplicate.errorKind, 'edit_token');
    sim.run(
      Inject(
        Command.edit(
          chat: chat,
          id: 'notes',
          base: first.docs!
              .singleWhere((d) => d.chat == chat && d.id == 'notes')
              .revision,
          text: 'peer sent',
          editToken: 'later',
        ),
      ),
    );
    expect(sim.s.docAt(key)!.lastEdit, 'later');
    final uncertain = step(
      sim.s,
      CoreSnapshot(
        Snapshot.fromJson({...duplicate.toJson(), 'seq': sent.seq, 'docs': []}),
      ),
    ).state;
    final copy = uncertain.notes[key]!;
    expect(copy.sent, isNull);
    expect(copy.text, 'peer sent');
    expect(copy.kept, ['sent']);
    expect(copy.unavailable, isFalse);
    expect(
      step(uncertain, NoteInput(key, const SendAgain())).state.notes[key]!.sent,
      isNull,
    );
    sim.fire(
      CoreSnapshot(Snapshot.fromJson({...duplicate.toJson(), 'seq': sent.seq})),
    );
    final note = sim.s.notes[key]!;
    expect(note.sent, isNull);
    expect(note.problem, isNull);
    expect(note.text, 'peer sent');
    expect(note.base, 'peer sent');
    sim.deliverAll();
    expect(sim.s.docAt(key)!.lastEdit, 'later');
  });

  test('an overtaken edit and selection keep typing on the newest note', () {
    final key = noteLink(chat, 'notes');
    final sim = Sim()..fire(const OpenNote(chat, 'notes'));
    final mark = sim.take();
    sim.fire(NoteInput(key, const Typed('sent', 4, 4)));
    final edit = sim.take();
    sim.fire(NoteInput(key, const Typed('sent!', 5, 5)));
    sim.run(
      Inject(
        Command.edited(
          chat: chat,
          id: 'notes',
          author: 'mira',
          at: 0,
          delete: 0,
          insert: 'peer ',
        ),
      ),
    );
    final newest = sim.s.core;
    expect(sim.s.notes[key]!.sent!.seq, edit.seq);
    sim.fire(CoreSnapshot(mark));
    expect(sim.s.marks[key]!.seq, isNull);
    sim.fire(CoreSnapshot(edit));
    expect(sim.s.core, same(newest));
    expect(sim.s.notes[key]!.base, 'peer sent');
    expect(sim.s.notes[key]!.text, 'peer sent!');
    expect(sim.inFlight, hasLength(1));
    sim.fire(CoreSnapshot(edit));
    expect(sim.inFlight, hasLength(1));
    sim.deliverAll();
    expect(sim.s.docAt(key)!.text, 'peer sent!');
    expect(sim.s.notes[key]!.sent, isNull);
    expect(sim.s.marks[key]!.seq, isNull);
  });

  test('an overtaken folder scan, share and close release the disk worker', () {
    final peer = SharedPeer(acceptWrites: true);
    final sim = Sim(answers: peer.answers)
      ..run(const SelectChat(chat))
      ..run(const AttachFile(chat))
      ..run(const BrowseLibrary());
    LibraryDialog browser() => switch (sim.s.dialog) {
      LibraryDialog d => d,
      _ => fail('missing browser'),
    };
    sim.fire(LibraryAct(browser(), const LibraryChoose(SharedPeer.folder)));
    sim.deliver(1);
    final latest = sim.s.core;
    expect(browser().sent, isNotNull);
    sim.deliver();
    expect(sim.s.core, same(latest));
    expect(browser().pending, isNull);
    final measure = LibraryMeasure(
      latest.library!.page!,
      SharedPeer.filename,
      chat,
    );
    sim.fire(LibraryAct(browser(), measure));
    sim.deliver(1);
    final stale = LibraryConfirm(sim.s.core.library!.review!.id);
    expect(browser().allows(sim.s, stale), isFalse);
    sim.deliver();
    expect(browser().pending, isNull);
    expect(browser().problem, isNull);
    expect(browser().allows(sim.s, stale), isTrue);
    expect(sim.effects, isEmpty, reason: 'still needs explicit consent');
    sim.run(LibraryAct(browser(), const LibraryCancel()));
    sim.run(LibraryAct(browser(), measure));
    expect(browser().allows(sim.s, stale), isFalse);
    sim.fire(LibraryAct(browser(), LibraryConfirm(browser().review!.id)));
    expect(sim.s.diskBusy, isTrue);
    sim.fire(CoreSnapshot(peer.push()));
    sim.deliver();
    expect(sim.s.dialog, isNull);
    expect(sim.s.offering, isEmpty);
    expect(sim.s.diskBusy, isTrue, reason: 'the accepted offer is copying');
    expect(sim.s.browsing, hasLength(1), reason: 'close pending');
    sim.fire(CoreSnapshot(peer.push({'file_pending': null})));
    expect(sim.s.diskBusy, isFalse);
    sim.deliver();
    expect(sim.s.diskBusy, isFalse, reason: 'close cannot revive the copy');
    expect(sim.s.browsing, isEmpty);
    expect(sim.s.core.library!.page, isNull);
  });

  test('catalog loss during confirmation explains the uncertain write', () {
    final peer = SharedPeer(acceptWrites: true);
    final sim = Sim(answers: peer.answers)
      ..run(const SelectChat(chat))
      ..run(const ShowFiles(chat))
      ..run(const ShowCatalog(chat));
    CatalogDialog catalog() => switch (sim.s.dialog) {
      CatalogDialog d => d,
      _ => fail('missing catalog'),
    };
    sim.fire(StartListing(catalog()));
    sim.fire(ReviewListing(catalog(), book));
    sim.fire(ConfirmListing(catalog()));
    sim.fire(CoreSnapshot(peer.push({'catalog': null})));
    expect(sim.s.dialog, isA<FilesDialog>());
    expect(sim.s.catalogNotice, contains('Could not confirm'));
    expect(sim.s.catalogDrafts[chat]?.metadata, book);
    sim.fire(CoreSnapshot(peer.push()));
    final answer = sim.take();
    sim.run(const ShowCatalog(chat));
    sim.fire(ResumeListing(catalog(), asNew: true));
    final newer = sim.s.catalogDrafts[chat]!;
    sim.fire(CoreSnapshot(answer));
    expect(sim.s.catalogNotice, contains('Saved here'));
    expect(sim.s.catalogDrafts[chat], same(newer));
    expect(catalog().edit, same(newer));
  });
}
