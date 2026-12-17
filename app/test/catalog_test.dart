import 'dart:convert';

import 'package:flutter_test/flutter_test.dart';
import 'package:hegeltest_flutter/hegeltest_flutter.dart';
import 'package:lalia/core/protocol.dart';
import 'package:lalia/ui/model.dart';

import 'support/catalog.dart';
import 'support/hegel.dart';

class Window {
  Window(Map<String, Object?> catalog, {List<FileRow> files = const []}) {
    fire(CoreSnapshot(snapshot(1, catalog, files: files)));
    fire(const ShowFiles('#dev'));
    final sent = fire(const ShowCatalog('#dev')).single;
    fire(CoreSnapshot(snapshot(2, catalog, seq: sent.seq, files: files)));
  }

  UiState state = UiState(clientId: 'run');
  CatalogDialog get dialog => switch (state.dialog) {
    CatalogDialog d => d,
    _ => fail('Catalog not open'),
  };
  CatalogRow get row => state.core.catalog!.rows.single;
  List<SendCommand> fire(UiEvent e) {
    final result = step(state, e);
    state = result.state;
    return result.effects.whereType<SendCommand>().toList();
  }
}

void main() {
  test(
    'an overtaken answer settles the active review without reverting the page',
    () {
      final w = Window(page());
      w.fire(StartListing(w.dialog));
      w.fire(ReviewListing(w.dialog, book));
      final sent = w.fire(ConfirmListing(w.dialog)).single;
      final newer = page(revision: 'later', rows: [listing()]);
      w.fire(CoreSnapshot(snapshot(4, newer)));
      expect(w.dialog.sent, sent.seq);
      w.fire(
        CoreSnapshot(snapshot(3, page(), seq: sent.seq, error: 'catalog_full')),
      );
      expect(w.dialog.sent, isNull);
      expect(w.dialog.error, contains('Catalog full'));
      expect(w.state.catalogDrafts['#dev']?.metadata, book);
      expect(w.state.core.rev, 4);
      expect(w.dialog.page(w.state)?.revision, 'later');
    },
  );

  property(
    'a late reply after exit is correlated, translated and never steals focus',
    (tc) {
      final w = Window(page());
      final write = tc.draw(booleans());
      final error = tc.draw(booleans())
          ? (write ? 'catalog_full' : 'invalid_page')
          : null;
      if (write) {
        w.fire(StartListing(w.dialog));
        w.fire(ReviewListing(w.dialog, book));
      }
      final sent = w
          .fire(write ? ConfirmListing(w.dialog) : BrowseCatalog(w.dialog, 0))
          .single;
      w.fire(const Escape());
      expect(w.state.dialog, isNull);
      w.fire(CoreSnapshot(snapshot(3, page(), seq: sent.seq + 1)));
      expect(w.state.catalogNotice, isNull);
      w.fire(CoreSnapshot(snapshot(4, page(), seq: sent.seq, error: error)));
      expect(w.state.dialog, isNull);
      expect(w.state.catalogDrafts.isNotEmpty, write && error != null);
      if (error != null) {
        expect(
          w.state.lastError,
          contains(write ? 'Catalog full' : 'allow this chat'),
        );
      } else if (write) {
        expect(w.state.catalogNotice, contains('saved on this device'));
      }
    },
  );

  test('an unknown listing cannot be republished by a stale confirmation', () {
    final w = Window(page(rows: [listing()]));
    w.fire(StartListing(w.dialog, row: w.row));
    w.fire(ReviewListing(w.dialog, book));
    final confirm = ConfirmListing(w.dialog);
    final sent = w.fire(confirm).single;
    final reload = w
        .fire(
          CoreSnapshot(
            snapshot(3, page(), seq: sent.seq, error: 'unknown_listing'),
          ),
        )
        .single;
    expect(reload.command.args['action'], containsPair('op', 'browse'));
    w.fire(CoreSnapshot(snapshot(4, page(), seq: reload.seq)));
    expect(w.dialog.error, contains('no longer exists'));
    expect(w.fire(confirm), isEmpty);
    w.fire(ResumeListing(w.dialog));
    expect(w.dialog.edit, isNull);
    w.fire(ResumeListing(w.dialog, asNew: true));
    expect(w.dialog.edit!.metadata, book);
    expect(w.dialog.edit!.id, isNot('title'));
    expect(w.fire(ConfirmListing(w.dialog)), isEmpty);
  });

  test(
    'a click can follow a rebuilt but unchanged row, never a withdrawn control',
    () {
      for (final allowed in [true, false]) {
        final w = Window(page(rows: [listing()]));
        final click = StartListing(w.dialog, row: w.row);
        w.fire(
          CoreSnapshot(
            snapshot(
              3,
              page(
                revision: 'later',
                rows: [
                  listing(controls: [if (allowed) 'publish']),
                ],
              ),
            ),
          ),
        );
        w.fire(click);
        expect(w.dialog.edit != null, allowed);
        if (!allowed) expect(w.dialog.error, contains('changed'));
      }
    },
  );

  test(
    'a short page keeps its bounds and incomplete ownership grants no edit',
    () {
      final data = page(
        limit: 3,
        total: 5,
        rows: [
          listing()..remove('mine'),
          listing(id: 'bad')..['episode'] = 1,
        ],
      );
      final w = Window(data);
      expect(w.state.core.catalog!.skipped, 2);
      w.fire(StartListing(w.dialog, row: w.row));
      expect(w.dialog.edit, isNull);
      final next = w.fire(BrowseCatalog(w.dialog, 3)).single;
      w.fire(
        CoreSnapshot(snapshot(3, data, seq: next.seq, error: 'invalid_page')),
      );
      final retry = w.fire(BrowseCatalog(w.dialog, 0)).single;
      expect(retry.command.args['action'], containsPair('limit', 3));
    },
  );

  test(
    'private typing stays out of diagnostics and never follows a new peer',
    () {
      final w = Window(page());
      w.fire(StartListing(w.dialog));
      w.fire(
        DraftListing(w.dialog, (
          title: '/private',
          edition: null,
          episode: null,
          category: null,
          offerId: null,
        )),
      );
      w.fire(const Escape());
      expect(w.state.catalogDrafts['#dev']!.metadata.title, '/private');
      expect(jsonEncode(w.state.toJson()), isNot(contains('/private')));
      w.fire(CoreSnapshot(snapshot(3, page(), remote: 'c')));
      expect(w.state.catalogDrafts, isEmpty);
    },
  );

  test(
    'a bad optional page isolates the failure; additions round trip without granting actions',
    () {
      final data = page(
        rows: [
          listing(controls: ['new']),
        ],
        failures: ['gone'],
        handoffTotal: 1,
      )..['extra'] = true;
      final s = Snapshot.decode(jsonEncode(snapshot(1, data, seq: 4).toJson()));
      expect(s.unprompted.seq, isNull);
      expect(s.unprompted.toJson()['catalog'], data);
      expect(s.catalog!.rows.single.controls, ['new']);
      expect(s.catalog!.failures.single, (id: 'gone', reason: 'deferred'));
      expect(snapshot(1, null).toJson(), isNot(contains('catalog')));
      for (final broken in [
        page()..['revision'] = 1,
        page(limit: 0),
        page(
          limit: 1,
          rows: [
            listing(),
            listing(id: 'second'),
          ],
        ),
      ]) {
        final bad = snapshot(1, broken);
        expect(bad.catalog, isNull);
        expect(bad.catalogError, 'invalid_snapshot');
        expect(bad.chats, isNotEmpty);
      }
      for (final broken in [
        page(rows: [listing(chat: '#other')]),
        page(rows: [listing(), listing()]),
        page(rows: [listing()..['listed_only'] = false]),
        page(rows: [listing()..['controls'] = true]),
        page(rows: [listing()..['category'] = 'hidden\u200b']),
        page(rows: [listing(offer: 'x' * 1025)]),
      ]) {
        final bad = snapshot(1, broken);
        expect(bad.catalog!.rows, isEmpty);
        expect(bad.catalog!.skipped, broken['total']);
        expect(bad.catalogError, isNull);
        expect(bad.chats, isNotEmpty);
      }
      final unavailable = Snapshot.fromJson({
        ...s.toJson(),
        'catalog': null,
        'catalog_error': 'storage',
      });
      expect(unavailable.unprompted.catalogError, 'storage');
      expect(unavailable.toJson()['catalog'], isNull);
    },
  );

  test(
    'a refused chat switch keeps the other chat hidden, and review is pinned to the pair',
    () {
      final w = Window(page(rows: [listing()]));
      w.fire(const Escape());
      expect(w.state.dialog, isNull);
      w.fire(const ShowFiles('#other'));
      expect(w.fire(const ShowCatalog('#dev')), isEmpty);
      final browse = w.fire(const ShowCatalog('#other')).single;
      expect(browse.command.args['action'], {
        'op': 'browse',
        'chat': '#other',
        'offset': 0,
        'limit': 25,
      });
      w.fire(
        CoreSnapshot(
          snapshot(
            3,
            page(rows: [listing()]),
            seq: browse.seq,
            error: 'invalid_page',
          ),
        ),
      );
      expect(w.dialog.error, contains('allow this chat'));
      w.fire(CoreSnapshot(snapshot(4, page(rows: [listing()]))));
      expect(w.dialog.page(w.state), isNull);
      expect(w.state.lastError, isNull);
      final refresh = w.fire(BrowseCatalog(w.dialog, 0)).single;
      final other = page(chat: '#other');
      w.fire(CoreSnapshot(snapshot(5, other, seq: refresh.seq)));
      w.fire(StartListing(w.dialog));
      w.fire(ReviewListing(w.dialog, book));
      final confirm = ConfirmListing(w.dialog);
      w.fire(CoreSnapshot(snapshot(6, other, remote: 'c')));
      expect(w.fire(confirm), isEmpty);
      expect(w.state.dialog, isNull);
    },
  );

  property(
    'only reviewed safe labels can go on the wire, once, under the allocated ID',
    (tc) {
      final w = Window(page());
      final count = tc.draw(integers(min: 125, max: 131));
      final (title, safe) = tc.draw(
        sampled([
          ('🎶' * count, count <= 128),
          ('AC/DC', true),
          ('a' * 512, true),
          ('É' * 257, false),
          ('', false),
          ('   ', false),
          (' /private/file', false),
          (r'C:\private', false),
          ('file:///private', false),
          ('../secret', false),
          for (final mark in [
            '\u0080',
            '\t',
            '\u200b',
            '\u202e',
            '\u2066',
            '\ufeff',
            '\ud800',
          ])
            ('label$mark', false),
        ]),
      );
      final optional = tc.draw(booleans());
      final data = (
        title: optional ? book.title : title,
        edition: optional ? title : null,
        category: null,
        episode: null,
        offerId: null,
      );
      expect(w.fire(StartListing(w.dialog)), isEmpty);
      expect(w.fire(ConfirmListing(w.dialog)), isEmpty);
      expect(w.fire(ReviewListing(w.dialog, data)), isEmpty);
      final confirm = ConfirmListing(w.dialog);
      final sent = w.fire(confirm);
      expect(sent, hasLength(safe ? 1 : 0));
      if (safe) {
        expect(sent.single.command.toJson(), {
          'op': 'catalog',
          'action': {
            'op': 'publish',
            'chat': '#dev',
            'id': 'run-1',
            'title': data.title,
            if (optional) 'edition': title,
          },
        });
      }
      expect(w.fire(confirm), isEmpty);
    },
  );

  property(
    'an edit or unlisting requires the current owner, metadata and particular control',
    (tc) {
      final unlist = tc.draw(booleans());
      final op = unlist ? 'unlist' : 'publish';
      final w = Window(page(rows: [listing()]));
      w.fire(StartListing(w.dialog, row: w.row, unlist: unlist));
      if (!unlist) w.fire(ReviewListing(w.dialog, book));
      final owner = tc.draw(sampled(['a', 'b']));
      final mine = tc.draw(booleans());
      final controls = tc.draw(
        sampled([
          ['publish'],
          ['unlist'],
          ['new'],
          ['publish', 'unlist'],
        ]),
      );
      final changed = tc.draw(booleans());
      final row = listing(owner: owner, mine: mine, controls: controls);
      if (changed) row['edition'] = 'Changed';
      w.fire(CoreSnapshot(snapshot(3, page(rows: [row]))));
      final sent = w.fire(ConfirmListing(w.dialog));
      final allowed = mine && owner == 'a' && controls.contains(op) && !changed;
      expect(sent, hasLength(allowed ? 1 : 0));
      if (allowed) {
        expect(sent.single.command.args['action'], {
          'op': op,
          'chat': '#dev',
          'id': 'title',
          if (!unlist) ...book.toJson(),
        });
      }
    },
  );

  property(
    'a file link needs the complete key and a current open offer; it sends no command',
    (tc) {
      final access = tc.draw(sampled(['open', 'revoked', 'expired', 'future']));
      final matches = tc.draw(booleans());
      final w = Window(
        page(
          rows: [listing(owner: 'b', mine: false, offer: 'offer')],
        ),
        files: [
          offer(),
          offer(sender: 'b', chat: '#other'),
          offer(sender: 'b', id: 'other'),
          if (matches) offer(sender: 'b', access: access),
        ],
      );
      expect(w.state.linkedFile(w.row)?.access, matches ? access : null);
      expect(w.fire(CatalogFiles(w.dialog, w.row)), isEmpty);
      if (matches && access == 'open') {
        expect(
          w.state.dialog,
          isA<FilesDialog>().having((d) => d.first, 'offer', (
            chat: '#dev',
            sender: 'b',
            id: 'offer',
          )),
        );
      } else {
        expect(w.state.dialog, isA<CatalogDialog>());
      }
    },
  );

  property(
    'paging discards offsets on revision changes even when the visible page is unchanged',
    (tc) {
      final limit = tc.draw(integers(min: 1, max: 12));
      final changed = tc.draw(booleans());
      final between = tc.draw(booleans());
      Map<String, Object?> inventory(int offset, String revision) => page(
        rows: [for (var i = 0; i < limit; i++) listing(id: 'id${offset + i}')],
        offset: offset,
        limit: limit,
        total: 2 * limit,
        revision: revision,
      );
      final w = Window(inventory(0, 'r1'));
      final next = w.fire(BrowseCatalog(w.dialog, limit)).single;
      expect(w.dialog.page(w.state), isNull);
      final answer = w.fire(
        CoreSnapshot(
          snapshot(
            3,
            inventory(limit, changed && between ? 'r2' : 'r1'),
            seq: next.seq,
          ),
        ),
      );
      final update = w.fire(
        CoreSnapshot(snapshot(4, inventory(limit, changed ? 'r2' : 'r1'))),
      );
      if (changed) {
        expect(between ? answer : update, hasLength(1));
        final reset = [...answer, ...update].single;
        expect(w.dialog.page(w.state), isNull);
        expect(reset.command.args['action'], {
          'op': 'browse',
          'chat': '#dev',
          'offset': 0,
          'limit': limit,
        });
        w.fire(CoreSnapshot(snapshot(5, inventory(0, 'r2'), seq: reset.seq)));
        expect(w.dialog.page(w.state)!.offset, 0);
      } else {
        expect([...answer, ...update], isEmpty);
        expect(w.dialog.page(w.state)!.offset, limit);
      }
    },
  );
}
