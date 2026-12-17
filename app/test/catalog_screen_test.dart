import 'dart:async';

import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:lalia/core/core.dart';
import 'package:lalia/core/protocol.dart';
import 'package:lalia/ui/app.dart';
import 'package:lalia/ui/store.dart';

import 'support/app.dart';
import 'support/catalog.dart';

class Peer implements Core {
  Peer(this.view, {this.files = const []});
  Map<String, Object?>? view;
  List<FileRow> files;
  final _events = StreamController<Snapshot>();
  final requests = <Map<String, Object?>>[];
  int _rev = 0;

  @override
  Stream<Snapshot> get snapshots => _events.stream;

  @override
  void send(Command command, int seq) {
    if (command.op == 'snapshot') {
      emit(seq: seq);
    } else {
      requests.add(command.toJson(seq));
    }
  }

  void emit({int? seq, String? error, String remote = 'b'}) => _events.add(
    snapshot(
      ++_rev,
      view,
      files: files,
      seq: seq,
      error: error,
      remote: remote,
    ),
  );

  void answer({String? error}) {
    if (requests.last case {'seq': final int seq}) emit(seq: seq, error: error);
  }

  @override
  Future<void> close() => _events.close();
}

Future<void> pump(WidgetTester t, Peer peer, {bool narrow = false}) async {
  if (narrow) {
    t.view.devicePixelRatio = 1;
    t.view.physicalSize = const Size(320, 520);
    t.platformDispatcher.textScaleFactorTestValue = 2;
    addTearDown(t.platformDispatcher.clearTextScaleFactorTestValue);
    addTearDown(t.view.reset);
  }
  final store = Store(peer, clientId: 'run');
  addTearDown(store.dispose);
  await t.pumpWidget(LaliaApp(store: store));
  await t.pumpAndSettle();
}

Future<void> tap(WidgetTester t, String id) async {
  await t.ensureVisible(byId(id));
  await t.pumpAndSettle();
  await t.tap(byId(id));
  await t.pumpAndSettle();
}

Future<void> open(WidgetTester t, Peer peer, {bool narrow = false}) async {
  await pump(t, peer, narrow: narrow);
  await headerAction(t, '#dev', 'files');
  await tap(t, 'files:#dev');
  await tap(t, 'catalog:#dev');
  expect(peer.requests.single['action'], {
    'op': 'browse',
    'chat': '#dev',
    'offset': 0,
    'limit': peer.view!['limit'],
  });
  peer.answer();
  await t.pumpAndSettle();
}

Future<void> reopen(WidgetTester t, Peer peer) async {
  await headerAction(t, '#dev', 'files');
  await tap(t, 'files:#dev');
  await tap(t, 'catalog:#dev');
  peer.answer();
  await t.pumpAndSettle();
}

void main() {
  for (final close in [false, true]) {
    Future<void> confirmUnlisting(
      WidgetTester t,
      Peer peer, {
      List<Map<String, Object?>> remaining = const [],
    }) async {
      await tap(t, 'catalog-confirm');
      expect(peer.requests.last['action'], {
        'op': 'unlist',
        'chat': '#dev',
        'id': 'title',
      });
      if (close) {
        await t.sendKeyEvent(LogicalKeyboardKey.escape);
        await t.pumpAndSettle();
      }
      peer.view = page(revision: '2', rows: remaining);
      peer.answer();
      await t.pumpAndSettle();
      if (close) await reopen(t, peer);
    }

    testWidgets('unlist with a separate draft, close before answer: $close', (
      t,
    ) async {
      final peer = Peer(page(rows: [listing()]));
      await open(t, peer);
      await tap(t, 'catalog-new');
      await t.enterText(byId('catalog-title'), 'Not for publication');
      await t.sendKeyEvent(LogicalKeyboardKey.escape);
      await t.pumpAndSettle();
      await reopen(t, peer);
      await tap(t, 'catalog-unlist:#dev:a:title');
      await confirmUnlisting(t, peer);
      await tap(t, 'catalog-resume');
      expect(find.text('Not for publication'), findsOneWidget);
    });

    testWidgets('unlist the draft’s original, close before answer: $close', (
      t,
    ) async {
      final other = listing(id: 'other')..['title'] = 'Another title';
      final peer = Peer(page(rows: [other, listing()]));
      await open(t, peer);
      await tap(t, 'catalog-edit:#dev:a:title');
      await t.enterText(byId('catalog-title'), 'Private edit');
      await t.enterText(byId('catalog-edition'), '');
      await t.enterText(byId('catalog-episode'), 'Unfinished');
      await tap(t, 'catalog-cancel');
      expect(find.textContaining('One draft per chat'), findsOneWidget);
      expect(byId('catalog-new'), findsNothing);
      expect(find.text('Edit'), findsNothing);
      expect(byId('catalog-resume'), findsOneWidget);
      await tap(t, 'catalog-unlist:#dev:a:title');
      expect(find.text('Title: AC/DC'), findsOneWidget);
      expect(find.textContaining('keep your draft'), findsOneWidget);
      await confirmUnlisting(t, peer, remaining: [other]);
      expect(byId('catalog-resume'), findsNothing);
      expect(byId('catalog-discard'), findsOneWidget);
      await tap(t, 'catalog-as-new');
      expect(find.text('Private edit'), findsOneWidget);
      expect(find.text('Unfinished'), findsOneWidget);
      await tap(t, 'catalog-review');
      expect(peer.requests, hasLength(close ? 3 : 2));
      await tap(t, 'catalog-confirm');
      expect(peer.requests.last['action'], {
        'op': 'publish',
        'chat': '#dev',
        'id': 'run-1',
        'title': 'Private edit',
        'episode': 'Unfinished',
        'category': 'Music',
      });
    });
  }

  testWidgets(
    'a hidden draft survives Escape and a revision reset on a later page',
    (t) async {
      final peer = Peer(page(limit: 1, rows: [listing(id: 'first')], total: 2));
      await open(t, peer, narrow: true);
      await tap(t, 'catalog-next');
      peer.view = page(limit: 1, offset: 1, total: 2, rows: [listing()]);
      peer.answer();
      await t.pumpAndSettle();
      await tap(t, 'catalog-edit:#dev:a:title');
      await t.enterText(byId('catalog-title'), 'My draft');
      await t.pump();
      peer.view!['revision'] = 'new';
      peer.emit();
      await t.pumpAndSettle();
      expect(peer.requests.last['action'], {
        'op': 'browse',
        'chat': '#dev',
        'offset': 0,
        'limit': 1,
      });
      peer.view = page(limit: 1, revision: 'new', rows: [listing()]);
      peer.answer();
      await t.pumpAndSettle();
      expect(find.text('Unpublished draft'), findsOneWidget);
      await tap(t, 'catalog-resume');
      expect(find.text('My draft'), findsOneWidget);
      await t.enterText(byId('catalog-episode'), 'The second');
      await t.sendKeyEvent(LogicalKeyboardKey.escape);
      await t.pumpAndSettle();
      expect(byId('dialog'), findsNothing);
      await reopen(t, peer);
      await tap(t, 'catalog-resume');
      await tap(t, 'catalog-review');
      expect(find.text('Title: My draft'), findsOneWidget);
      expect(find.text('Episode: The second'), findsOneWidget);
      await t.sendKeyEvent(LogicalKeyboardKey.escape);
      await t.pumpAndSettle();
      expect(byId('dialog'), findsNothing);
      expect(peer.requests, hasLength(4));
    },
  );

  testWidgets(
    'a conflicting edit refreshes before another review and shows both versions',
    (t) async {
      final peer = Peer(page(limit: 3, rows: [listing()]));
      await open(t, peer);
      await tap(t, 'catalog-edit:#dev:a:title');
      await t.enterText(byId('catalog-title'), 'Proposed');
      await t.pump();
      await tap(t, 'catalog-review');
      await tap(t, 'catalog-confirm');
      peer.answer(error: 'conflicting_listing');
      await t.pumpAndSettle();
      expect(byId('catalog-confirm'), findsNothing);
      expect(peer.requests.last['action'], {
        'op': 'browse',
        'chat': '#dev',
        'offset': 0,
        'limit': 3,
      });
      peer.view = page(
        limit: 3,
        revision: '2',
        rows: [listing()..['title'] = 'Saved'],
      );
      peer.answer();
      await t.pumpAndSettle();
      expect(find.textContaining('Not saved.'), findsOneWidget);
      expect(find.text('Saved'), findsOneWidget);
      expect(byId('catalog-confirm'), findsNothing);
      await tap(t, 'catalog-resume');
      await tap(t, 'catalog-review');
      expect(find.text('Title: Proposed'), findsOneWidget);
      await tap(t, 'catalog-confirm');
      expect(peer.requests.last['action'], {
        'op': 'publish',
        'chat': '#dev',
        'id': 'title',
        'title': 'Proposed',
        'edition': 'Live',
        'category': 'Music',
      });
    },
  );

  testWidgets(
    'an unreadable entry does not hide a good title or blame storage',
    (t) async {
      final peer = Peer(
        page(
          rows: [
            listing()..remove('controls'),
            listing(id: 'bad')..['title'] = 'Unsafe\u202e',
            listing(id: 'ok')..['title'] = 'Safe',
          ],
        ),
      );
      await open(t, peer);
      expect(find.textContaining('Skipped 1'), findsOneWidget);
      expect(find.textContaining('Unsafe'), findsNothing);
      expect(find.textContaining('storage'), findsNothing);
      expect(find.text('Safe'), findsOneWidget);
      expect(byId('catalog-edit:#dev:a:title'), findsNothing);
      expect(byId('catalog-edit:#dev:a:ok'), findsOneWidget);
    },
  );

  testWidgets(
    'close while saving returns to chat; a late success is visible there',
    (t) async {
      final peer = Peer(page());
      await open(t, peer);
      await tap(t, 'catalog-new');
      expect(find.text('Title cannot be blank.'), findsNothing);
      await t.enterText(byId('catalog-title'), 'Draft');
      await t.pump();
      await tap(t, 'catalog-review');
      await tap(t, 'catalog-confirm');
      await t.tap(find.byTooltip('Close'));
      await t.pumpAndSettle();
      expect(byId('dialog'), findsNothing);
      peer.answer();
      await t.pumpAndSettle();
      expect(
        find.textContaining('Listing saved on this device.'),
        findsOneWidget,
      );
      expect(byId('dialog'), findsNothing);
    },
  );

  testWidgets('no catalog affordance on a core without one', (t) async {
    final peer = Peer(null);
    await pump(t, peer);
    expect(byId('files:#dev'), findsNothing);
    peer.files = [offer()];
    peer.emit();
    await t.pumpAndSettle();
    await tap(t, 'files:#dev');
    expect(byId('catalog:#dev'), findsNothing);
    expect(peer.requests, isEmpty);
  });

  testWidgets(
    'keyboard review at narrow width, refusal, correction and unlisting',
    (t) async {
      final peer = Peer(page());
      await open(t, peer, narrow: true);
      expect(find.text('No titles listed.'), findsOneWidget);
      await tap(t, 'catalog-new');
      expect(t.testTextInput.isVisible, isTrue);
      await t.enterText(byId('catalog-title'), '/secret');
      await t.pumpAndSettle();
      expect(find.textContaining('instead of a file path'), findsOneWidget);
      // Only the modal barrier dismisses without taking focus.
      expect(clickedWithoutFocus(t), ['Close']);
      await t.enterText(byId('catalog-title'), 'AC/DC');
      await t.sendKeyEvent(LogicalKeyboardKey.tab);
      await t.pumpAndSettle();
      t.testTextInput.enterText('Live');
      await t.pumpAndSettle();
      await tap(t, 'catalog-review');
      expect(find.text('Audience: #dev · Paired device b'), findsOneWidget);
      expect(find.text('Edition: Live'), findsOneWidget);
      expect(peer.requests, hasLength(1));
      await tap(t, 'catalog-back');
      expect(find.text('AC/DC'), findsOneWidget);
      await tap(t, 'catalog-review');
      await tap(t, 'catalog-confirm');
      expect(peer.requests.last['action'], {
        'op': 'publish',
        'chat': '#dev',
        'id': 'run-1',
        'title': 'AC/DC',
        'edition': 'Live',
      });
      peer.emit(seq: 90, error: 'storage');
      await t.pumpAndSettle();
      expect(byId('catalog-confirm'), findsNothing);
      peer.answer(error: 'invalid_listing');
      await t.pumpAndSettle();
      expect(find.textContaining('Check the labels'), findsOneWidget);
      await tap(t, 'catalog-back');
      await t.enterText(byId('catalog-title'), 'Live set');
      await t.pumpAndSettle();
      await tap(t, 'catalog-review');
      await tap(t, 'catalog-confirm');
      expect(peer.requests.last['action'], {
        'op': 'publish',
        'chat': '#dev',
        'id': 'run-1',
        'title': 'Live set',
        'edition': 'Live',
      });
      peer.view = page(
        rows: [listing(id: 'run-1')..['title'] = 'Live set'],
        revision: '2',
      );
      peer.answer();
      await t.pumpAndSettle();
      await tap(t, 'catalog-unlist:#dev:a:run-1');
      expect(find.textContaining('saved copies remain'), findsOneWidget);
      expect(peer.requests, hasLength(3));
      await tap(t, 'catalog-confirm');
      expect(peer.requests.last['action'], {
        'op': 'unlist',
        'chat': '#dev',
        'id': 'run-1',
      });
      peer.view = page(revision: '3');
      peer.answer();
      await t.pumpAndSettle();
      expect(find.text('No titles listed.'), findsOneWidget);
    },
  );

  testWidgets(
    'edit clears omitted fields, links only our open offer and rechecks at confirmation',
    (t) async {
      final peer = Peer(
        page(rows: [listing()]),
        files: [
          offer(),
          offer(sender: 'b', id: 'peer'),
          offer(id: 'old', access: 'expired'),
        ],
      );
      await open(t, peer);
      await tap(t, 'catalog-edit:#dev:a:title');
      await t.enterText(byId('catalog-edition'), '');
      await t.enterText(byId('catalog-episode'), 'One');
      await tap(t, 'catalog-link');
      expect(byId('catalog-offer:peer'), findsNothing);
      expect(byId('catalog-offer:old'), findsNothing);
      await tap(t, 'catalog-offer:offer');
      await tap(t, 'catalog-review');
      expect(find.text('Offer ID: offer'), findsOneWidget);
      peer.files = [offer(access: 'revoked')];
      peer.emit();
      await t.pumpAndSettle();
      expect(find.textContaining('Remove the link'), findsOneWidget);
      expect(peer.requests, hasLength(1));
      await tap(t, 'catalog-back');
      await tap(t, 'catalog-remove-link');
      await tap(t, 'catalog-review');
      await tap(t, 'catalog-confirm');
      expect(peer.requests.last['action'], {
        'op': 'publish',
        'chat': '#dev',
        'id': 'title',
        'title': 'AC/DC',
        'episode': 'One',
        'category': 'Music',
      });
    },
  );

  testWidgets(
    'browse independent handoff pages, reset after change, then view an exact remote offer',
    (t) async {
      final row = listing(owner: 'b', mine: false, offer: 'offer');
      final peer = Peer(
        page(limit: 1, rows: [row], failures: ['old'], handoffTotal: 2),
        files: [
          offer(),
          offer(sender: 'b', chat: '#other'),
        ],
      );
      await open(t, peer);
      expect(find.textContaining('Linked file unavailable'), findsOneWidget);
      expect(find.text('Edit'), findsNothing);
      expect(find.text('Unlist'), findsNothing);
      await tap(t, 'catalog-next');
      expect(peer.requests.last['action'], {
        'op': 'browse',
        'chat': '#dev',
        'offset': 1,
        'limit': 1,
      });
      peer.view = page(
        limit: 1,
        offset: 1,
        total: 1,
        failures: ['removed'],
        handoffTotal: 2,
      );
      peer.answer();
      await t.pumpAndSettle();
      expect(find.textContaining('removed · Ask the peer'), findsOneWidget);
      peer.view!['revision'] = 'later';
      peer.emit();
      await t.pumpAndSettle();
      expect(peer.requests.last['action'], {
        'op': 'browse',
        'chat': '#dev',
        'offset': 0,
        'limit': 1,
      });
      peer.view = page(limit: 1, rows: [row], revision: 'later');
      peer.files = [offer(), offer(sender: 'b')];
      peer.answer();
      await t.pumpAndSettle();
      expect(find.textContaining('Showing the first page'), findsOneWidget);
      expect(find.text('Download'), findsNothing);
      await tap(t, 'catalog-file:#dev:b:title');
      expect(byId('shared-file-action:download:#dev:b:offer'), findsOneWidget);
      expect(peer.requests, hasLength(3));
      expect(peer.requests.every((r) => r['op'] == 'catalog'), isTrue);
    },
  );
}
