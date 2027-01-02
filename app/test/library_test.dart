import 'dart:async';
import 'dart:convert';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:hegeltest_flutter/hegeltest_flutter.dart';
import 'package:lalia/core/core.dart';
import 'package:lalia/core/protocol.dart';
import 'package:lalia/ui/app.dart';
import 'package:lalia/ui/model.dart';
import 'package:lalia/ui/store.dart';

import 'support/app.dart';
import 'support/hegel.dart';
import 'support/shared_peer.dart';
import 'support/shared_screens.dart';

const chat = '#dev';
const filename = 'Alpine Light.mkv';
final peer = 'ab' * 32;
final digest = 'c3' * 32;
final review = {
  'id': 'opaque',
  'chat': chat,
  'recipient': peer,
  'filename': filename,
  'blob': {'id': digest, 'size': 17},
  'retention': 'separate_approval',
};
const page = {
  'revision': 4,
  'offset': 0,
  'limit': 3,
  'sort': 'name',
  'total': 12,
  'stale': false,
  'skipped': 1,
  'breadcrumbs': ['Media'],
  'entries': [
    {'kind': 'video', 'name': filename, 'size': 17, 'modified': 18},
    {'kind': 'folder', 'name': 'Films', 'size': 0, 'modified': 17},
    {'kind': 'audio', 'name': 'Long', 'size': 3000, 'modified': 16},
  ],
};

Snapshot snapshot(
  int rev, {
  int? seq,
  String? error,
  String? busy,
  Map<String, Object?>? listing = page,
  Map<String, Object?>? result,
  List<String>? controls,
  Map<String, Object?> extra = const {},
}) => Snapshot.fromJson({
  'rev': rev,
  'seq': seq,
  'online': true,
  'chats': [
    for (final id in [chat, '#other'])
      {'id': id, 'name': id, 'kind': 'channel'},
  ],
  'rows': [],
  'file_peer': peer,
  'remote_endpoint': peer,
  'files': [],
  'file_offer_chats': [chat],
  'error': error,
  'file_error': error,
  'library': {
    'max_bytes': 2048,
    'busy': busy,
    'page': listing,
    'review': result,
    'controls': ?controls,
  },
  ...extra,
});

class Browser {
  Browser() {
    fire(CoreSnapshot(snapshot(1, listing: null)));
    fire(const AttachFile(chat));
    fire(const BrowseLibrary());
  }
  UiState s = UiState(clientId: 'test');
  LibraryDialog get dialog => switch (s.dialog) {
    final LibraryDialog d => d,
    _ => fail('No browser'),
  };
  LibraryPage get current => s.core.library!.page!;
  List<Effect> fire(UiEvent e) {
    final next = step(s, e);
    s = next.state;
    return next.effects;
  }

  List<Effect> act(LibraryAction action) => fire(LibraryAct(dialog, action));
  SendCommand send(LibraryAction action) => switch (act(action)) {
    [final SendCommand command] => command,
    _ => fail('Expected ${action.op}'),
  };
  void choose() {
    final cmd = send(const LibraryChoose('/example/'));
    fire(
      CoreSnapshot(snapshot(2, seq: cmd.seq, busy: 'scanning', listing: null)),
    );
    fire(CoreSnapshot(snapshot(3)));
  }

  void measure() {
    final cmd = send(LibraryMeasure(current, filename, chat));
    fire(CoreSnapshot(snapshot(4, seq: cmd.seq, busy: 'measuring')));
  }

  void reviewed() {
    choose();
    measure();
    fire(CoreSnapshot(snapshot(5, result: review)));
  }
}

void main() {
  test('a future view round-trips, including through an unrelated answer', () {
    final future = {
      'busy': 'sorting',
      'max_bytes': 12,
      'future': [true],
      'page': {
        ...page,
        'sort': 'artist',
        'entries': [
          {'kind': 'record', 'name': 'New', 'size': 0, 'modified': 99},
        ],
      },
      'review': {...review, 'retention': 'future'},
    };
    final s = Snapshot.decode(
      jsonEncode(snapshot(3, seq: 1, extra: {'library': future})),
    );
    expect(s.library!.page!.entries.single?.kind, 'record');
    expect(s.unprompted.toJson()['library'], future);
    expect(s.unprompted.seq, isNull);
    expect(Snapshot.empty.toJson(), isNot(contains('library')));
  });

  test(
    'a malformed optional library cannot take down chat or allow a share',
    () {
      const valid = {'max_bytes': 2048, 'page': page};
      for (final damaged in [
        'unexpected',
        {...valid, 'max_bytes': -1},
        {
          ...valid,
          'controls': ['review', false],
        },
        {
          ...valid,
          'page': {...page, 'stale': 1},
        },
        {
          ...valid,
          'page': {...page, 'limit': 0},
        },
        {
          ...valid,
          'page': {
            ...page,
            'breadcrumbs': ['../private'],
          },
        },
        {
          ...valid,
          'review': {...review, 'blob': null},
        },
        {
          ...valid,
          'review': {...review, 'filename': 'not/a/name'},
        },
        for (final blob in [
          {'id': 'invalid', 'size': 17},
          {'id': digest, 'size': -1},
        ])
          {
            ...valid,
            'review': {...review, 'blob': blob},
          },
      ]) {
        final snap = snapshot(8, seq: 7, extra: {'library': damaged});
        expect(snap.library, isNull, reason: '$damaged');
        expect(snap.chats.first.id, chat);
        expect(snap.seq, 7);
        final b = Browser()..reviewed();
        final confirm = LibraryAct(b.dialog, const LibraryConfirm('opaque'));
        b.fire(CoreSnapshot(snap));
        expect(b.fire(confirm), isEmpty);
        expect(b.s.canChooseFolder(chat), isFalse);
      }
      expect(() => snapshot(9, extra: {'chats': 'bad'}), throwsFormatException);
    },
  );

  test('unreadable rows keep their slots but cannot authorize a share', () {
    const selected = {
      'name': filename,
      'kind': 'video',
      'size': 17,
      'modified': 18,
    };
    for (final bad in [
      null,
      ['future'],
      {...selected, 'modified': null},
      {...selected, 'modified': 0.5},
      {...selected, 'size': null},
      {...selected, 'size': -1},
      for (final name in [
        '..',
        ' ',
        'a:b',
        'a\\b',
        'a/b',
        'a\nb',
        'a\u0085b',
        'clip\u202emp4',
        'a\u2066b',
        'é' * 128,
        '\ud800',
      ])
        {...selected, 'name': name},
    ]) {
      final listing = {
        ...page,
        'entries': [
          bad,
          {...selected, 'name': 'Good'},
        ],
      };
      final b = Browser()..reviewed();
      final confirm = LibraryAct(b.dialog, const LibraryConfirm('opaque'));
      b.fire(CoreSnapshot(snapshot(6, listing: listing, result: review)));
      expect(b.s.core.library!.toJson()['page'], listing);
      expect(b.current.entries.map((e) => e?.name), [null, 'Good']);
      expect(b.dialog.review, isNull);
      expect(b.fire(confirm), isEmpty);
      b.fire(CoreSnapshot(snapshot(7, listing: listing)));
      expect(b.act(LibraryMeasure(b.current, filename, chat)), isEmpty);
      b.send(LibraryMeasure(b.current, 'Good', chat));
    }
  });

  test(
    'losing permission or changing the pairing explains why the folder closed',
    () {
      for (final (change, reason) in [
        ({'file_offer_chats': <String>[]}, 'conversation'),
        ({'file_peer': 'new'}, 'paired device'),
        ({'remote_endpoint': 'new'}, 'paired device'),
        ({'library': null}, 'browsing'),
      ]) {
        final b = Browser()..reviewed();
        final confirm = LibraryAct(b.dialog, const LibraryConfirm('opaque'));
        final close = b
            .fire(CoreSnapshot(snapshot(6, result: review, extra: change)))
            .whereType<SendCommand>()
            .single;
        expect(close.command.args['action'], {'op': 'close'});
        b.fire(CoreSnapshot(snapshot(7, seq: close.seq, listing: null)));
        expect(
          b.s.dialog,
          isA<LibraryUnavailableDialog>().having(
            (d) => d.reason,
            'explanation',
            contains(reason),
          ),
        );
        expect(jsonEncode(b.s.toJson()), isNot(contains('/example')));
        expect(b.s.core.library?.page, isNull);
        expect(b.s.core.library?.review, isNull);
        expect(b.fire(confirm), isEmpty);
        expect(b.fire(const Escape()), isEmpty);
        expect(b.s.dialog, isNull);
      }
    },
  );

  test('a worker completion preserves unrelated chat and file problems', () {
    final b = Browser()
      ..choose()
      ..measure();
    b.fire(
      CoreSnapshot(
        snapshot(
          5,
          result: review,
          error: 'could not save',
          extra: {'file_error': 'file_post_failed'},
        ),
      ),
    );
    expect(b.s.lastError, 'could not save');
    expect(b.s.errorUnprompted, isTrue);
    expect(b.s.fileNotice, contains('no post'));
    expect(b.dialog.review?.filename, filename);
    expect(b.dialog.problem, isNull);

    final scan = Browser()..choose();
    final refresh = scan.send(const LibraryRefresh());
    scan.fire(CoreSnapshot(snapshot(4, seq: refresh.seq, busy: 'scanning')));
    scan.fire(CoreSnapshot(snapshot(5, error: 'storage')));
    expect(scan.s.lastError, contains('storage'));
    expect(scan.dialog.problem, isNull);
    expect(scan.dialog.pending, isNull);
  });

  test('a disk failure cannot take over a successful scan or vice versa', () {
    for (final (error, notice) in [
      ('unavailable', 'not on this device'),
      ('cancelled', 'cancelled'),
      ('unsupported', 'unsupported'),
      ('/private/path', 'file'),
    ]) {
      final b = Browser()..choose();
      final cmd = b.send(const LibraryRefresh());
      b.fire(CoreSnapshot(snapshot(4, seq: cmd.seq, busy: 'scanning')));
      b.fire(
        CoreSnapshot(
          snapshot(5, error: error, listing: {...page, 'revision': 5}),
        ),
      );
      expect(b.dialog.pending, isNull);
      expect(b.dialog.problem, isNull);
      expect(b.s.lastError, contains(notice));
      expect(b.s.errorUnprompted, isTrue);
      expect(jsonEncode(b.s.toJson()), isNot(contains('/private/path')));
    }

    final b = Browser()..choose();
    final cmd = b.send(LibraryEnter(b.current, 'Films'));
    b.fire(CoreSnapshot(snapshot(4, seq: cmd.seq, busy: 'scanning')));
    // The export has its own receipt. The scan is still running.
    b.fire(
      CoreSnapshot(
        snapshot(5, seq: 99, error: 'unavailable', busy: 'scanning'),
      ),
    );
    expect(b.dialog.pending, isA<LibraryEnter>());
    expect(b.s.lastError, contains('not on this device'));
    b.fire(CoreSnapshot(snapshot(6, error: 'unavailable')));
    expect(b.dialog.problem, contains('Check access'));
    expect(b.s.lastError, contains('not on this device'));
  });

  test('an export finishing alongside the same page keeps its failure', () {
    for (final (error, notice) in [
      ('unavailable', 'not on this device'),
      ('file_cancelled', 'Stopped.'),
      ('cancelled', 'cancelled'),
      ('unsupported', 'unsupported'),
    ]) {
      final b = Browser()..choose();
      final cmd = b.send(LibraryPageTo(b.current, 0));
      b.fire(
        CoreSnapshot(
          snapshot(
            4,
            seq: cmd.seq,
            busy: 'scanning',
            extra: {
              'file_pending': {
                'seq': 42,
                'chat': chat,
                'id': 'other',
                'op': 'export',
              },
            },
          ),
        ),
      );
      b.fire(CoreSnapshot(snapshot(5, error: error)));
      expect(b.s.lastError, contains(notice));
      expect(b.s.errorUnprompted, isTrue);
      expect(b.dialog.problem, isNull);
      expect(b.dialog.pending, isNull);
    }
  });

  test('a failed measurement never releases an echoed review', () {
    final b = Browser()
      ..choose()
      ..measure();
    b.fire(CoreSnapshot(snapshot(5, error: 'unavailable', result: review)));
    expect(b.dialog.problem, contains('Check access'));
    expect(b.act(const LibraryConfirm('opaque')), isEmpty);
  });

  test('a review cannot move outside the visible window or name two rows', () {
    const selected = {
      'kind': 'video',
      'name': filename,
      'size': 17,
      'modified': 18,
    };
    final others = [
      for (var i = 0; i < 200; i++) {...selected, 'name': 'Video $i'},
    ];
    final large = {...page, 'limit': 500, 'total': 500};
    final visible = {
      ...large,
      'entries': [selected, ...others],
    };
    final hidden = {
      ...large,
      'entries': [...others, selected],
    };
    for (final duplicate in [
      selected,
      {...selected, 'modified': null},
    ]) {
      final listing = {
        ...large,
        'entries': [selected, ...others, duplicate],
      };
      final b = Browser()..choose();
      b.fire(CoreSnapshot(snapshot(4, listing: listing)));
      expect(b.current.entries.first, isNull);
      expect(b.current.entries.last?.name, 'Video 198');
      expect(b.act(LibraryMeasure(b.current, filename, chat)), isEmpty);
      b.send(LibraryMeasure(b.current, 'Video 0', chat));
    }
    final b = Browser()..choose();
    b.fire(CoreSnapshot(snapshot(4, listing: visible)));
    final measure = b.send(LibraryMeasure(b.current, filename, chat));
    b.fire(
      CoreSnapshot(
        snapshot(5, seq: measure.seq, listing: visible, busy: 'measuring'),
      ),
    );
    b.fire(CoreSnapshot(snapshot(6, listing: visible, result: review)));
    final confirm = LibraryAct(b.dialog, const LibraryConfirm('opaque'));
    expect(b.dialog.allows(b.s, confirm.action), isTrue);
    b.fire(CoreSnapshot(snapshot(7, listing: hidden, result: review)));
    expect(b.dialog.review, isNull);
    expect(b.fire(confirm), isEmpty);
    expect(b.s.offering, isEmpty);
  });

  testWidgets('a paired #general review names only the paired device', (
    tester,
  ) async {
    final pair = SharedPeer();
    final store = await pumpApp(tester, core: pair);
    store.dispatch(const SelectChat('#general'));
    await SharedScreen.shareReview.visit(
      tester,
      '#general',
      peer: pair,
      check: (_) {},
    );
    expect(find.textContaining('Recipient:'), findsOneWidget);
    expect(find.textContaining('paired device'), findsOneWidget);
    expect(find.textContaining('General members'), findsNothing);
    expect(find.text('Share with General'), findsNothing);
  });

  testWidgets(
    'labels identify the audience and lost access removes the review',
    (tester) async {
      final core = _Core();
      addTearDown(core.close);
      final store = Store(core, clientId: 'test');
      addTearDown(store.dispose);
      void deliver(
        int rev, {
        int? seq,
        String? busy,
        bool measured = false,
        String dmName = '@Mira',
        bool sharedDm = false,
        bool ambiguous = false,
        bool revoked = false,
      }) {
        store.dispatch(
          CoreSnapshot(
            snapshot(
              rev,
              seq: seq,
              busy: busy,
              listing: rev < 3
                  ? null
                  : {
                      ...page,
                      'sort': 'unknown-sort',
                      'entries': [
                        {
                          'kind': 'video',
                          'name': filename,
                          'size': 17,
                          'modified': 18,
                        },
                        {
                          'kind': 'unknown-kind',
                          'name': 'Future',
                          'size': 42,
                          'modified': 3,
                        },
                      ],
                    },
              result: measured ? review : null,
              extra: {
                'chats': [
                  {'id': chat, 'name': 'Development', 'kind': 'channel'},
                  {'id': '@mira', 'name': dmName, 'kind': 'dm'},
                  if (ambiguous) {'id': '@sam', 'name': '@Sam', 'kind': 'dm'},
                ],
                'file_offer_chats': [
                  if (!revoked) chat,
                  if (sharedDm) '@mira',
                  if (ambiguous) '@sam',
                ],
              },
            ),
          ),
        );
      }

      void act(LibraryAction action) {
        if (store.state.dialog case final LibraryDialog d) {
          store.dispatch(LibraryAct(d, action));
        } else {
          fail('Browser closed early');
        }
      }

      await tester.pumpWidget(LaliaApp(store: store));
      deliver(1);
      store.dispatch(const AttachFile(chat));
      store.dispatch(const BrowseLibrary());
      act(const LibraryChoose('/example'));
      deliver(2, seq: core.commands.last.seq, busy: 'scanning');
      deliver(3);
      await tester.pumpAndSettle();
      expect(find.textContaining('unknown-'), findsNothing);
      expect(find.textContaining('Unknown type'), findsOneWidget);
      act(LibraryMeasure(store.state.core.library!.page!, filename, chat));
      deliver(4, seq: core.commands.last.seq, busy: 'measuring');
      deliver(5, measured: true);
      await tester.pumpAndSettle();
      expect(find.text('Conversation: Development'), findsOneWidget);
      expect(find.text('Recipient: Paired device'), findsOneWidget);
      expect(find.textContaining(peer), findsNothing);
      deliver(6, measured: true, sharedDm: true);
      await tester.pumpAndSettle();
      expect(find.text('Recipient: Mira'), findsOneWidget);
      deliver(7, measured: true, sharedDm: true, ambiguous: true);
      await tester.pumpAndSettle();
      expect(find.text('Recipient: Paired device'), findsOneWidget);
      deliver(8, measured: true, sharedDm: true, dmName: '@Mira\u202e');
      await tester.pumpAndSettle();
      expect(find.text('Recipient: Paired device'), findsOneWidget);
      deliver(9, measured: true, revoked: true);
      await tester.pumpAndSettle();
      expect(find.textContaining('no longer receive files'), findsOneWidget);
      expect(find.textContaining(filename), findsNothing);
      expect(byId('library-confirm'), findsNothing);
    },
  );

  testWidgets('larger pages show and authorize only consecutive windows', (
    tester,
  ) async {
    final core = _Core();
    addTearDown(core.close);
    final store = Store(core, clientId: 'test');
    addTearDown(store.dispose);
    await tester.pumpWidget(LaliaApp(store: store));
    store.dispatch(CoreSnapshot(snapshot(1, listing: null)));
    store.dispatch(const AttachFile(chat));
    store.dispatch(const BrowseLibrary());
    LibraryDialog dialog() => switch (store.state.dialog) {
      final LibraryDialog d => d,
      _ => fail('Expected an open browser'),
    };
    store.dispatch(LibraryAct(dialog(), const LibraryChoose('/example')));

    final rows = [
      for (var i = 0; i < 500; i++)
        {
          'kind': i == 0 || i == 201 ? 'folder' : 'video',
          'name': i == 17 ? 'Unsafe\nname' : 'Entry $i',
          'size': i == 0 ? 4096 : 17,
          'modified': i == 449 ? null : 1,
        },
    ];
    var rev = 1;
    Map<String, Object?>? previous;
    Future<LibraryPage> deliver(int offset, int count, {int? total}) async {
      final listing = {
        ...page,
        'offset': offset,
        'limit': 500,
        'total': total ?? rows.length,
        'entries': rows.sublist(offset, offset + count),
      };
      store.dispatch(
        CoreSnapshot(
          snapshot(
            ++rev,
            seq: core.commands.last.seq,
            busy: 'scanning',
            listing: previous,
          ),
        ),
      );
      store.dispatch(CoreSnapshot(snapshot(++rev, listing: listing)));
      previous = listing;
      await tester.pumpAndSettle();
      expect(store.state.core.library!.toJson()['page'], listing);
      return store.state.core.library!.page!;
    }

    Future<void> press(String id, [int? offset]) async {
      final target = byId('library-$id');
      await tester.ensureVisible(target);
      await tester.pumpAndSettle();
      await tester.tap(target);
      await tester.pumpAndSettle();
      expect(
        core.commands.last.command.args['action'],
        offset == null
            ? {'op': 'refresh'}
            : {'op': 'page', 'revision': 4, 'offset': offset, 'limit': 200},
      );
    }

    final first = await deliver(0, 500);
    expect(find.textContaining('1–200 of 500'), findsOneWidget);
    expect(find.text('Entry 18 unavailable'), findsOneWidget);
    expect(find.textContaining('Unsafe'), findsNothing);
    expect(byId('library-entry-17'), findsNothing);
    expect(find.text('Entry 199'), findsOneWidget);
    expect(find.text('Entry 200'), findsNothing);
    expect(find.textContaining('Too large'), findsNothing);
    expect(
      dialog().allows(store.state, LibraryEnter(first, 'Entry 0')),
      isTrue,
    );
    expect(
      dialog().allows(store.state, LibraryMeasure(first, 'Entry 0', chat)),
      isFalse,
    );
    expect(
      dialog().allows(store.state, LibraryMeasure(first, 'Entry 200', chat)),
      isFalse,
    );
    expect(
      dialog().allows(store.state, LibraryEnter(first, 'Entry 201')),
      isFalse,
    );
    await press('next', 200);
    final second = await deliver(200, 300);
    expect(find.textContaining('201–400 of 500'), findsOneWidget);
    expect(
      dialog().allows(store.state, LibraryMeasure(second, 'Entry 200', chat)),
      isTrue,
    );
    expect(
      dialog().allows(store.state, LibraryMeasure(first, 'Entry 200', chat)),
      isFalse,
    );
    await press('next', 400);
    await deliver(400, 100);
    expect(find.textContaining('401–500 of 500'), findsOneWidget);
    expect(find.text('Entry 450 unavailable'), findsOneWidget);
    expect(find.text('Entry 450'), findsOneWidget);
    expect(byId('library-next'), findsNothing);
    await press('previous', 200);
    await deliver(200, 0);
    expect(find.textContaining('Page unavailable'), findsOneWidget);
    expect(find.textContaining('No entries here'), findsNothing);
    expect(byId('library-next'), findsNothing);
    await press('refresh');
    await deliver(0, 12);
    await press('next', 12);
    await deliver(12, 0, total: 12);
    expect(find.textContaining('End of folder'), findsOneWidget);
    expect(byId('library-next'), findsNothing);
    await press('refresh');
    await deliver(0, 0, total: 0);
    expect(find.text('No entries here'), findsOneWidget);
    expect(byId('library-next'), findsNothing);
    expect(byId('library-previous'), findsNothing);
    expect(store.state.offering, isEmpty);
  });

  test('confirm waits for disk work, even before its first progress push', () {
    final b = Browser()..reviewed();
    const confirm = LibraryConfirm('opaque');
    const key = (chat: chat, sender: 'me', id: 'other');
    final card = {
      'chat': chat,
      'id': 'other',
      'sender': 'me',
      'recipient': peer,
      'filename': 'other.mkv',
      'outgoing': true,
      'blob': {'id': 'abc', 'size': 10},
      'access': 'open',
      'download': 'cached',
      'bytes': 10,
      'retryable': false,
      'sender_online': true,
      'source_status': 'online',
      'retention': 'kept',
      'recorder': 'none',
      'can_approve': false,
      'controls': ['verify'],
      'recorder_online': false,
    };
    b.fire(
      CoreSnapshot(
        snapshot(
          6,
          result: review,
          extra: {
            'files': [card],
          },
        ),
      ),
    );
    final check = b
        .fire(const FileAct(key, 'verify'))
        .whereType<SendCommand>()
        .single;
    expect(b.act(confirm), isEmpty);
    b.fire(
      CoreSnapshot(
        snapshot(
          7,
          seq: check.seq,
          result: review,
          extra: {
            'file_pending': {
              'seq': 22,
              'chat': chat,
              'id': key.id,
              'op': 'export',
            },
          },
        ),
      ),
    );
    expect(b.act(confirm), isEmpty);
    b.fire(CoreSnapshot(snapshot(8, result: review)));
    expect(b.s.offering, isEmpty);
    b.send(confirm);
  });

  test(
    'a copy refused after Escape reports its failure outside the browser',
    () {
      final b = Browser()..reviewed();
      final sent = b.send(const LibraryConfirm('opaque'));
      b.fire(
        CoreSnapshot(
          snapshot(
            6,
            extra: {
              'file_pending': {
                'seq': sent.seq,
                'chat': chat,
                'id': 'opaque',
                'op': 'offer',
              },
            },
          ),
        ),
      );
      final close = b.fire(const Escape()).whereType<SendCommand>().single;
      b.fire(CoreSnapshot(snapshot(7, seq: close.seq, listing: null)));
      expect(b.s.offering, contains(sent.seq));
      b.fire(
        CoreSnapshot(
          snapshot(8, seq: sent.seq, error: 'file_changed', listing: null),
        ),
      );
      expect(b.s.lastError, contains('changed'));
      expect(b.s.errorUnprompted, isFalse);
      expect(b.s.dialog, isNull);
      expect(b.s.offering, isEmpty);
      expect(b.s.browsing, isEmpty);
    },
  );

  property('only the visible row of the current page can be measured', (tc) {
    final b = Browser()..choose();
    final stale = tc.draw(booleans(p: 0.2));
    final allowed = tc.draw(booleans(p: 0.8));
    final revision = tc.draw(booleans(p: 0.8))
        ? 4
        : tc.draw(integers(min: 1, max: 50));
    final offset = tc.draw(booleans(p: 0.8)) ? 0 : 3;
    final name = tc.draw(booleans())
        ? filename
        : tc.draw(sampled(['Films', 'Long', 'missing']));
    final target = tc.draw(booleans(p: 0.8)) ? chat : '#other';
    final observed = LibraryPage.fromJson({
      ...page,
      'revision': revision,
      'offset': offset,
    });
    b.fire(
      CoreSnapshot(
        snapshot(
          4,
          listing: {...page, 'stale': stale},
          controls: [if (allowed) 'review', 'refresh', 'up'],
        ),
      ),
    );
    final effects = b.act(LibraryMeasure(observed, name, target));
    if (allowed &&
        !stale &&
        revision == 4 &&
        offset == 0 &&
        name == filename &&
        target == chat) {
      expect(effects.single, isA<SendCommand>());
    } else {
      expect(effects, isEmpty);
    }
    expect(b.s.offering, isEmpty);
    expect(b.act(const LibraryConfirm('opaque')), isEmpty);
  });

  property(
    'only an explicit confirmation of the exact current review releases its id',
    (tc) {
      final b = Browser()..reviewed();
      final original = LibraryAct(b.dialog, const LibraryConfirm('opaque'));
      final change = tc.draw(
        sampled([
          'none',
          'chat',
          'recipient',
          'id',
          'filename',
          'size',
          'hash',
          'retention',
          'stale',
          'revision',
          'controls',
          'busy',
          'revoked',
          'different peer',
          'cancel',
          'close',
          'other chat',
          'stopped',
        ]),
      );
      final updated = {
        ...review,
        if ([
          'chat',
          'recipient',
          'id',
          'filename',
          'retention',
        ].contains(change))
          change: 'replacement',
        if (change == 'size' || change == 'hash')
          'blob': {
            'id': change == 'hash' ? 'f' * 64 : digest,
            'size': change == 'size' ? 18 : 17,
          },
      };
      switch (change) {
        case 'cancel':
          b.send(const LibraryCancel());
        case 'close':
          b.fire(const Escape());
        case 'other chat':
          b.fire(const SelectChat('#other'));
        case 'stopped':
          b.fire(const CoreStopped('gone'));
        default:
          b.fire(
            CoreSnapshot(
              snapshot(
                6,
                result: updated,
                listing: {
                  ...page,
                  'stale': change == 'stale',
                  if (change == 'revision') 'revision': 5,
                },
                controls: change == 'controls' ? ['cancel'] : null,
                busy: change == 'busy' ? 'measuring' : null,
                extra: {
                  if (change == 'revoked') 'file_offer_chats': [],
                  if (change == 'different peer') 'file_peer': 'someone else',
                },
              ),
            ),
          );
      }
      expect(
        b.fire(LibraryAct(original.dialog, const LibraryConfirm('wrong'))),
        isEmpty,
      );
      final effects = b.fire(original);
      if (change == 'none') {
        final sent = effects.whereType<SendCommand>().single;
        expect(jsonDecode(sent.command.encode(sent.seq)), {
          'seq': sent.seq,
          'op': 'library',
          'action': {'op': 'confirm', 'id': 'opaque'},
        });
        expect(b.s.offering, [sent.seq]);
        expect(b.fire(original), isEmpty);
      } else {
        expect(effects, isEmpty);
        expect(b.s.offering, isEmpty);
      }
      if (b.s.dialog == null) {
        expect(b.s.core.library?.page, isNull);
        expect(b.s.core.library?.review, isNull);
      }
    },
  );

  test(
    'stale listings only permit recovery; asynchronous diagnostics stay local',
    () {
      final b = Browser()..choose();
      final first = b.current;
      final cmd = b.send(LibraryPageTo(first, 3));
      b.fire(CoreSnapshot(snapshot(4, busy: 'scanning', seq: cmd.seq)));
      expect(b.act(LibraryEnter(first, 'Films')), isEmpty);
      b.fire(
        CoreSnapshot(
          snapshot(
            5,
            error: '/local/private/path',
            listing: {...page, 'stale': true},
          ),
        ),
      );
      expect(b.dialog.problem, isNotNull);
      expect(jsonEncode(b.s.toJson()), isNot(contains('/local')));
      expect(b.s.lastError, isNull);
      expect(b.s.fileNotice, isNull);
      for (final action in [
        LibraryEnter(first, 'Films'),
        LibraryPageTo(first, 0),
        LibraryMeasure(first, filename, chat),
      ]) {
        expect(b.act(action), isEmpty);
      }
      expect(b.dialog.allows(b.s, const LibraryRefresh()), isTrue);
      expect(b.send(LibraryUp(first)).command.args['action'], {
        'op': 'up',
        'revision': 4,
      });
    },
  );

  test(
    'an old review on a receipt or after cancellation never authorizes a share',
    () {
      final b = Browser()..choose();
      final measure = b.send(LibraryMeasure(b.current, filename, chat));
      b.fire(CoreSnapshot(snapshot(4, seq: measure.seq, result: review)));
      expect(b.act(const LibraryConfirm('opaque')), isEmpty);
      final cancel = b.send(const LibraryCancel());
      b.fire(CoreSnapshot(snapshot(5, seq: cancel.seq)));
      b.fire(CoreSnapshot(snapshot(6, result: review)));
      expect(b.act(const LibraryConfirm('opaque')), isEmpty);
      expect(b.dialog.review, isNull);
    },
  );

  test('late measurement cannot revive an uncertain or changed review', () {
    for (final completion in [
      snapshot(5, result: review, error: 'file_changed'),
      snapshot(5, result: {...review, 'filename': 'Other file.mkv'}),
      snapshot(5, result: review, seq: 99),
      snapshot(5, result: review, listing: {...page, 'revision': 8}),
      snapshot(6, result: review),
    ]) {
      final b = Browser()..choose();
      final measure = b.send(LibraryMeasure(b.current, filename, chat));
      b.fire(CoreSnapshot(completion));
      b.fire(CoreSnapshot(snapshot(4, seq: measure.seq, busy: 'measuring')));
      expect(b.dialog.review, isNull);
      expect(b.dialog.problem, contains('Cancel'));
      expect(b.act(const LibraryConfirm('opaque')), isEmpty);
      expect(b.act(const LibraryCancel()), hasLength(1));
    }
  });

  test('a late failed measurement requires cancellation even on replay', () {
    final b = Browser()..choose();
    final measure = b.send(LibraryMeasure(b.current, filename, chat));
    b.fire(CoreSnapshot(snapshot(5, result: review)));
    final failed = snapshot(4, seq: measure.seq, error: 'unavailable');
    for (var copy = 0; copy < 2; copy++) {
      b.fire(CoreSnapshot(failed));
      expect(b.dialog.problem, contains('Check access'));
      expect(b.dialog.problem, contains('Cancel'));
      expect(b.act(const LibraryConfirm('opaque')), isEmpty);
    }
    expect(b.act(const LibraryCancel()), hasLength(1));
  });

  test('a late receipt cannot attest to a review across lost access', () {
    final b = Browser()..choose();
    final measure = b.send(LibraryMeasure(b.current, filename, chat));
    b.fire(CoreSnapshot(snapshot(5, result: review)));
    b.fire(
      CoreSnapshot(
        snapshot(
          4,
          seq: measure.seq,
          busy: 'measuring',
          extra: {'safe_mode': 'text_only'},
        ),
      ),
    );
    expect(b.dialog.review, isNull);
    expect(b.act(const LibraryConfirm('opaque')), isEmpty);
  });

  test('close forgets immediately and cannot revive an in-flight review', () {
    final b = Browser()
      ..choose()
      ..measure();
    final close = b.fire(const Escape()).whereType<SendCommand>().single;
    expect(close.command.args['action'], {'op': 'close'});
    expect(b.s.core.library!.page, isNull);
    b.fire(const AttachFile(chat));
    b.fire(const BrowseLibrary());
    b.fire(CoreSnapshot(snapshot(5, result: review)));
    expect(b.s.core.library!.page, isNull);
    expect(b.s.core.library!.review, isNull);
    expect(b.act(const LibraryConfirm('opaque')), isEmpty);
    b.fire(CoreSnapshot(snapshot(6, seq: close.seq, listing: null)));
    expect(b.dialog.pending, isNull);
    expect(b.s.browsing, isEmpty);
  });

  test('retry file_busy explicitly, then stop the exact copy job', () {
    final b = Browser()..reviewed();
    const confirm = LibraryConfirm('opaque');
    final first = b.send(confirm);
    b.fire(
      CoreSnapshot(
        snapshot(6, seq: first.seq, error: 'file_busy', result: review),
      ),
    );
    expect(b.dialog.review!.id, 'opaque');
    expect(b.dialog.problem, contains('Wait'));
    final retry = b.send(confirm);
    expect(retry.seq, isNot(first.seq));
    expect(b.act(const LibraryCancel()), isEmpty);
    b.fire(
      CoreSnapshot(
        snapshot(
          7,
          extra: {
            'file_pending': {
              'seq': retry.seq,
              'chat': chat,
              'id': 'opaque',
              'op': 'offer',
            },
          },
        ),
      ),
    );
    expect(b.fire(StopFileWork(first.seq)), isEmpty);
    final stop = b
        .fire(StopFileWork(retry.seq))
        .whereType<SendCommand>()
        .single;
    expect(stop.command.args['action'], {
      'op': 'cancel_pending',
      'seq': retry.seq,
    });
    b.fire(CoreSnapshot(snapshot(8, seq: retry.seq, error: 'file_cancelled')));
    expect(b.dialog.problem, contains('not shared'));
    expect(b.act(confirm), isEmpty);
  });

  testWidgets(
    'a native folder choice needs a separate private browse request',
    (tester) async {
      final core = _Core();
      addTearDown(core.close);
      final store = Store(core, clientId: 'test');
      addTearDown(store.dispose);
      await tester.pumpWidget(LaliaApp(store: store));
      store.dispatch(CoreSnapshot(snapshot(1, listing: null)));
      store.dispatch(const AttachFile(chat));
      store.dispatch(const BrowseLibrary());
      await tester.pumpAndSettle();
      final field = find.descendant(
        of: byId('library-path'),
        matching: find.byType(TextField),
      );
      await tester.enterText(field, '/previous/folder');
      await tester.pumpAndSettle();
      store.dispatch(const Escape());
      store.dispatch(const AttachFile(chat));
      store.dispatch(const BrowseLibrary());
      await tester.pumpAndSettle();
      expect(find.text('/previous/folder'), findsNothing);
      expect(core.commands.single.command.args['action'], {'op': 'close'});
      tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(
        const MethodChannel('lalia/path'),
        (call) async {
          expect(call.method, 'folder');
          expect(call.arguments, isNull);
          return '/private/videos';
        },
      );
      await tester.tap(find.text('Browse folders…'));
      await tester.pumpAndSettle();
      expect(core.commands, hasLength(1));
      expect(find.text('Browse “/private/videos”'), findsOneWidget);
      await tester.tap(byId('library-save'));
      await tester.pumpAndSettle();
      expect(core.commands.skip(1).single.command.args['action'], {
        'op': 'choose',
        'path': '/private/videos',
      });
    },
    variant: TargetPlatformVariant.only(TargetPlatform.linux),
  );

  for (final scale in [1.0, 2.0]) {
    testWidgets('private selection and explicit share decision at $scale×', (
      tester,
    ) async {
      tester.view.devicePixelRatio = 1;
      tester.view.physicalSize = scale == 1
          ? const Size(1120, 800)
          : const Size(320, 570);
      tester.platformDispatcher.textScaleFactorTestValue = scale;
      addTearDown(tester.platformDispatcher.clearTextScaleFactorTestValue);
      addTearDown(tester.view.reset);
      final core = _Core();
      addTearDown(core.close);
      final store = Store(core, clientId: 'test');
      addTearDown(store.dispose);
      await tester.pumpWidget(LaliaApp(store: store));
      Future<void> deliver(Snapshot s) async {
        store.dispatch(CoreSnapshot(s));
        await tester.pumpAndSettle();
      }

      Future<void> press(String id) async {
        final target = byId('library-$id');
        await tester.ensureVisible(target);
        await tester.pumpAndSettle();
        await tester.tap(target);
        await tester.pumpAndSettle();
      }

      await deliver(snapshot(1, listing: null, extra: {'library': null}));
      store.dispatch(const AttachFile(chat));
      await tester.pumpAndSettle();
      expect(byId('library-open'), findsNothing);
      await deliver(snapshot(2, listing: null));
      await press('open');
      final field = find.descendant(
        of: byId('library-path'),
        matching: find.byType(TextField),
      );
      await tester.enterText(field, '/example/../forbidden');
      await tester.testTextInput.receiveAction(TextInputAction.done);
      expect(core.commands, isEmpty);
      await tester.enterText(field, '/example');
      await tester.pumpAndSettle();
      await press('save');
      expect(core.commands.single.command.args['action'], {
        'op': 'choose',
        'path': '/example',
      });
      await deliver(
        snapshot(
          3,
          seq: core.commands.last.seq,
          busy: 'scanning',
          listing: null,
        ),
      );
      expect(byId('library-entry-0'), findsNothing);
      await deliver(snapshot(4));
      expect(find.textContaining('Too large'), findsOneWidget);
      expect(find.textContaining('1 skipped'), findsOneWidget);
      await press('entry-0');
      expect(core.commands.last.command.args['action'], {
        'op': 'review',
        'revision': 4,
        'name': filename,
        'chat': chat,
      });
      await deliver(
        snapshot(5, seq: core.commands.last.seq, busy: 'measuring'),
      );
      expect(byId('library-confirm'), findsNothing);
      await deliver(snapshot(6, result: review));
      expect(find.textContaining(filename), findsOneWidget);
      expect(find.text('Recipient: Paired device'), findsOneWidget);
      expect(find.textContaining(peer), findsNothing);
      expect(find.text(digest), findsOneWidget);
      expect(find.text('17 B'), findsOneWidget);
      expect(find.textContaining('separate approval'), findsOneWidget);
      expect(find.textContaining('Films'), findsNothing);
      await tester.ensureVisible(byId('library-confirm'));
      await tester.pumpAndSettle();
      expect(exposedIds(tester), contains('library-confirm'));
      expect(
        [
          ...clickedWithoutFocus(tester),
          ...pressedWithoutFocus(tester),
        ].where((id) => id != 'Close'),
        isEmpty,
      );
      final confirm = scale == 1;
      await press(confirm ? 'confirm' : 'cancel');
      await deliver(snapshot(7, seq: core.commands.last.seq));
      if (!confirm) {
        await tester.sendKeyEvent(LogicalKeyboardKey.escape);
        await tester.pumpAndSettle();
      }
      expect(store.state.dialog, isNull);
      expect(store.state.core.library!.page, isNull);
      expect(core.commands.map((c) => c.command.args['action']), [
        {'op': 'choose', 'path': '/example'},
        {'op': 'review', 'revision': 4, 'name': filename, 'chat': chat},
        if (confirm) {'op': 'confirm', 'id': 'opaque'} else {'op': 'cancel'},
        {'op': 'close'},
      ]);
    });
  }
}

class _Core implements Core {
  final commands = <SendCommand>[];
  final _controller = StreamController<Snapshot>();
  @override
  Stream<Snapshot> get snapshots => _controller.stream;
  @override
  void send(Command command, int seq) {
    if (command.op != 'snapshot') commands.add(SendCommand(command, seq));
  }

  @override
  Future<void> close() => _controller.close();
}
