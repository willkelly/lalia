import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:crypto/crypto.dart' show sha256;
import 'package:flutter/services.dart' show MethodCall;
import 'package:flutter/widgets.dart' show Size, SizedBox;
import 'package:flutter_test/flutter_test.dart';
import 'package:hegeltest_flutter/hegeltest_flutter.dart'
    show booleans, integers;
import 'package:lalia/core/core.dart' show CoreFailure, DiskFull, DiskIoFailure;
import 'package:lalia/core/line_core.dart';
import 'package:lalia/core/network_pairing.dart';
import 'package:lalia/core/process_core.dart';
import 'package:lalia/core/protocol.dart';
import 'package:lalia/ui/app.dart';
import 'package:lalia/ui/desktop_files.dart';
import 'package:lalia/ui/drafts.dart';
import 'package:lalia/ui/friend_networks.dart';
import 'package:lalia/ui/ident.dart';
import 'package:lalia/ui/model.dart';
import 'package:lalia/ui/pane.dart' show Log;
import 'package:lalia/ui/store.dart';

import 'support/hegel.dart';
import 'support/until.dart';

typedef _Fields = Map<String, Object?>;
const _chat = '#general';
final _database = 'a' * 64;
final _network = 'b' * 64;
final _local = 'c' * 64;
String _body(Object value) => base64Encode(utf8.encode(jsonEncode(value)));
_Fields _entry(String chat, String text) => {
  'chat': chat,
  'drafts': [
    [text, 0, 0, null],
  ],
};

class _Peer extends LineCore {
  factory _Peer(String path) => _Peer._(StreamController<String>(), path);
  _Peer._(this.lines, String path)
    : super(lines.stream, path, false, broadcast: true);
  final StreamController<String> lines;
  final requests = StreamController<_Fields>();
  final others = <String>[];
  CoreFailure? publicationError;

  @override
  void sendLine(String line) {
    final command = jsonDecode(line);
    if (command is! _Fields) throw const FormatException();
    if (command['op'] == 'drafts') {
      requests.add(command);
    } else {
      others.add(line);
    }
  }

  void push(
    int rev, {
    Object? refused,
    bool held = false,
    bool ready = false,
    bool signIn = false,
    bool homeRecovered = false,
    bool linked = false,
    bool missed = false,
    bool unreadable = false,
  }) => lines.add(
    jsonEncode({
      'rev': rev,
      if (linked || missed) 'recovery_review': 'f' * 64,
      if (missed) 'recovery_missed': true,
      if (unreadable) 'recovery_unreadable': true,
      if (linked) ...{
        'recovered_devices': ['d' * 64],
        'recovered_work': [
          {'chat': _chat, 'text': '/nick restored', 'note': null},
          {'chat': _chat, 'text': 'private note', 'note': 'Title'},
          {'chat': safeChannel.id, 'text': 'unsent Safe text', 'note': null},
        ],
      },
      if (homeRecovered) ...{
        'home_recovered': true,
        'block_coverage': 'partial',
      },
      if (held) ...{
        'recovery_hold': true,
        if (ready) 'recovery_ready': true,
        if (signIn) 'recovery_sign_in': true,
        'network_read_only': 'Recovery in progress. Drafts only.',
      },
      if (refused != null) ...{
        'seq': refused,
        'error': 'Your disk is full.',
        'network_warning': 'Your disk is full.',
      },
      'network_id': _network,
      'local_endpoint': _local,
      'draft_database': _database,
      'online': false,
      'routes': {},
      'rows': [],
      'chats': [generalChannel.toJson(), safeChannel.toJson()],
    }),
  );

  @override
  Future<void> cancel() => close();
  @override
  Future<void> finishRecovery() async {
    await close();
    if (publicationError case final error?) throw error;
  }

  @override
  Future<void> close() async {
    await lines.close();
    unawaited(requests.close());
  }
}

class _Switch implements FriendProfiles {
  _Switch(this.peer);
  final _Peer peer;
  @override
  String get profile => 'original';
  @override
  Future<Snapshot> friends(String path) =>
      throw StateError('unexpected lookup');
  @override
  Future<_Peer> openProfile(FriendProfile expected) async {
    expect(expected.path, peer.stateFile);
    return peer;
  }
}

void main() {
  test(
    'opening pages cannot change selection, repeat or answer commands',
    () async {
      final page = {
        'rev': 1,
        'network_id': _network,
        'local_endpoint': _local,
        'draft_database': _database,
        'online': false,
        'routes': <String, Object?>{},
        'opening_pane': _chat,
        'pane_layout': {
          'focus': _chat,
          'panes': [
            {'chat': _chat, 'column': 0, 'weight': 1, 'selected': true},
          ],
        },
        'chats': [generalChannel.toJson()],
        'rows': [],
      };
      final ordinary = {...page}..remove('opening_pane');
      for (final bad in [
        page,
        {...page, 'recovery_hold': true},
        {...page, 'rows': 'not a list'},
        {...page, 'pane_layout': null},
      ]) {
        final peer = _Peer('synthetic');
        final store = Store(peer, clientId: 'synthetic');
        peer.lines.add(jsonEncode(page));
        await until(store, (_) => store.openingLayout != null);
        peer.lines.add(jsonEncode(bad));
        await until(store, (_) => store.openingLayout == null);
        expect(store.state.coreStopped, isNull);
        expect(peer.draftDatabase, isNull);
        peer.lines.add(jsonEncode(ordinary));
        await peer.requests.stream.first;
        peer.lines.add(
          jsonEncode({'draft_reply': 1, 'generation': '2' * 64, 'entries': []}),
        );
        await until(store, (s) => s.baseline);
        expect(store.state.coreStopped, isNull);
        store.dispose();
        await peer.close();
      }
      for (final invalid in [
        [
          {...page, 'seq': 1},
        ],
        [
          {...page, 'draft_reply': 1},
        ],
        [
          page,
          {...ordinary, 'draft_database': 'f' * 64},
        ],
        [
          page,
          {...ordinary, 'local_endpoint': 'f' * 64},
        ],
        [
          page,
          {...ordinary, 'recovery_hold': true},
        ],
        [
          page,
          {
            'history_recovery': 'locked',
            'database': 'f' * 64,
            'check': 'history',
            'required': 123,
          },
        ],
      ]) {
        final peer = _Peer('synthetic');
        final store = Store(peer, clientId: 'synthetic');
        for (final line in invalid) {
          peer.lines.add(jsonEncode(line));
        }
        await until(store, (s) => s.coreStopped != null);
        expect(store.openingLayout, isNull);
        expect(store.state.baseline, isFalse);
        expect(peer.draftDatabase, isNull);
        expect(store.historyRecovery, isNull);
        store.dispose();
        expect(peer.others.map((line) => jsonDecode(line)['op']), ['snapshot']);
      }
    },
  );

  testWidgets('first paint ends on row 105 with 108 unread after it', (
    tester,
  ) async {
    final peer = _Peer('synthetic');
    final store = Store(peer, clientId: 'synthetic');
    addTearDown(store.dispose);
    await tester.pumpWidget(LaliaApp(store: store));
    final history = [
      for (var i = 1; i <= 213; i++)
        Row(
          chat: _chat,
          id: 'row-$i',
          eventId: i.toRadixString(16).padLeft(64, '0'),
          author: 'e' * 64,
          text: 'Message $i ${'wrapped text ' * (i % 12)}',
          status: 'received',
        ).toJson(),
    ];
    peer.lines.add(
      jsonEncode({
        'rev': 1,
        'network_id': _network,
        'local_endpoint': _local,
        'draft_database': _database,
        'online': false,
        'routes': <String, Object?>{},
        'opening_pane': _chat,
        'pane_layout': {
          'focus': _chat,
          'panes': [
            {'chat': _chat, 'column': 0, 'weight': 1, 'selected': true},
          ],
        },
        'chats': [generalChannel.toJson()],
        'rows': history.sublist(5, 105),
      }),
    );
    await tester.idle();
    await tester.pump();
    final log = tester.getRect(find.byType(Log));
    double bottom(int i) => tester
        .getBottomLeft(
          find.bySemanticsIdentifier(ident('msg', _chat, 'row-$i')),
        )
        .dy;
    expect(bottom(105), closeTo(log.bottom, 0.1));
    expect(bottom(104), inExclusiveRange(log.top, bottom(105)));
    await tester.pumpAndSettle();
    expect(bottom(105), closeTo(log.bottom, 0.1));
    expect(peer.others.map((line) => jsonDecode(line)['op']), ['snapshot']);
    await tester.pumpWidget(const SizedBox());
    await peer.close();
  });

  testWidgets(
    'focused window paints before the next read without identifying a writer',
    (tester) async {
      await tester.binding.setSurfaceSize(const Size(1440, 720));
      addTearDown(() => tester.binding.setSurfaceSize(null));
      final peer = _Peer('synthetic');
      final store = Store(peer, clientId: 'synthetic');
      addTearDown(store.dispose);
      await tester.pumpWidget(LaliaApp(store: store));
      const other = '#discord-7-8';
      final opening = {
        'rev': 1,
        'network_id': _network,
        'local_endpoint': _local,
        'draft_database': _database,
        'online': false,
        'routes': <String, Object?>{},
        'pane_layout': {
          'focus': _chat,
          'panes': [
            {'chat': other, 'column': 0, 'weight': 1, 'selected': true},
            {'chat': _chat, 'column': 1, 'weight': 1, 'selected': true},
          ],
        },
      };
      peer.lines.add(
        jsonEncode({
          ...opening,
          'opening_pane': _chat,
          'chats': [generalChannel.toJson()],
          'rows': [
            Row(
              chat: _chat,
              id: 'local',
              eventId: 'd' * 64,
              author: 'e' * 64,
              text: 'Verified first',
              status: 'received',
            ).toJson(),
          ],
        }),
      );
      await tester.pumpAndSettle();
      expect(
        find.textContaining('Verified first', findRichText: true),
        findsOneWidget,
      );
      expect(find.text('Loading…'), findsOneWidget);
      expect(peer.draftDatabase, isNull);
      peer.lines.add(
        jsonEncode({
          ...opening,
          'opening_pane': other,
          'chats': [
            {
              'id': other,
              'kind': 'channel',
              'encrypted': true,
              'name': '#Birch',
            },
          ],
          'discord_channels': {
            other: {'count': 0, 'loaded': true, 'older': null, 'newer': null},
          },
          'rows': [],
        }),
      );
      await tester.pumpAndSettle();
      expect(find.text('#Birch'), findsOneWidget);
      expect(
        find.textContaining('Verified first', findRichText: true),
        findsOneWidget,
      );
      expect(store.state.baseline, isFalse);
      expect(peer.others.map((line) => jsonDecode(line)['op']), ['snapshot']);
      peer.lines.add(
        jsonEncode({
          'history_recovery': 'locked',
          'database': _database,
          'check': 'history',
          'required': 123,
        }),
      );
      await tester.pumpAndSettle();
      expect(
        find.textContaining('Verified first', findRichText: true),
        findsNothing,
      );
      expect(find.text('Continue'), findsOneWidget);
      await tester.tap(find.text('Keep locked'));
      expect(jsonDecode(peer.others.last)['history_recovery'], 'keep');
      await tester.pumpWidget(const SizedBox());
      await peer.close();
    },
  );

  testWidgets(
    'History recovery shows the backup after a resumed installation',
    (tester) async {
      final peer = _Peer('synthetic');
      final store = Store(peer, clientId: 'synthetic');
      addTearDown(store.dispose);
      await tester.pumpWidget(LaliaApp(store: store));
      peer.lines.add(
        jsonEncode({
          'history_recovery': 'restored',
          'backup': '/private/dated-original',
        }),
      );
      await tester.pump();
      await tester.pump();
      expect(find.textContaining('/private/dated-original'), findsOneWidget);
      expect(find.text('Continue'), findsNothing);
      await peer.close();
      await tester.pumpWidget(const SizedBox());
    },
  );

  testWidgets('interrupted replacement offers setup in a separate folder', (
    tester,
  ) async {
    final peer = _Peer('synthetic');
    final store = Store(peer, clientId: 'synthetic');
    addTearDown(store.dispose);
    final folders = <String>[];
    var cancelled = true;
    tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(
      desktopPaths,
      (MethodCall call) async {
        expect(call.method, 'folder');
        return cancelled ? null : '/new';
      },
    );
    await tester.pumpWidget(
      LaliaApp(
        store: store,
        onRecoveryFolder: (path) async => folders.add(path),
      ),
    );
    peer.lines.add(jsonEncode({'history_recovery': 'unverified'}));
    await peer.close();
    await tester.pump();
    await tester.pump();
    expect(find.text('Continue'), findsNothing);
    expect(find.textContaining('Local-only Safe messages'), findsOneWidget);
    await tester.tap(find.text('Choose an empty folder…'));
    await tester.pump();
    expect(folders, isEmpty);
    cancelled = false;
    await tester.tap(find.text('Choose an empty folder…'));
    await tester.pump();
    expect(folders, ['/new']);
    expect(store.state.baseline, isFalse);
    await tester.pumpWidget(const SizedBox());
  });

  for (final (reply, message) in [
    ('full', 'Free space and reopen'),
    ('io', 'The disk may be failing'),
    (null, 'reopen it to check recovery'),
  ]) {
    testWidgets('History recovery: ${reply ?? 'lost reply'} after Continue', (
      tester,
    ) async {
      final peer = _Peer('synthetic');
      final store = Store(peer, clientId: 'synthetic');
      addTearDown(store.dispose);
      await tester.pumpWidget(LaliaApp(store: store));
      peer.lines.add(
        jsonEncode({
          'history_recovery': 'locked',
          'database': '1' * 64,
          'check': 'permissions',
          'required': 32 << 20,
        }),
      );
      await tester.pump();
      await tester.pump();
      expect(find.textContaining('device permissions'), findsOneWidget);
      await tester.tap(find.text('Continue'));
      if (reply != null) {
        peer.lines.add(
          jsonEncode({'history_recovery': reply, 'required': 32 << 20}),
        );
      }
      await peer.close();
      await tester.pump();
      expect(find.textContaining(message), findsOneWidget);
      expect(find.text('Continue'), findsNothing);
      expect(
        find.textContaining('original history is untouched'),
        findsNothing,
      );
      expect(store.state.baseline, isFalse);
      expect(peer.draftDatabase, isNull);
      await tester.pumpWidget(const SizedBox());
    });
  }

  test('History recovery refuses the old generation after Continue', () async {
    final peer = _Peer('synthetic');
    final store = Store(peer, clientId: 'synthetic');
    addTearDown(store.close);
    peer.lines.add(
      jsonEncode({
        'history_recovery': 'locked',
        'database': _database,
        'check': 'index',
        'required': 32 << 20,
      }),
    );
    await until(
      store,
      (_) => store.historyRecovery?.status == RecoveryStatus.locked,
    );
    store.decideRecovery(rebuild: true);
    peer.lines.add(
      jsonEncode({
        'history_recovery': 'restored',
        'backup': '/private/original',
      }),
    );
    peer.push(1);
    await until(store, (s) => s.coreStopped != null);
    expect(peer.draftDatabase, isNull);
    expect(store.state.baseline, isFalse);
  });

  test(
    'network switch shows the recovery choice without awaiting a snapshot',
    () async {
      final peer = _Peer('other');
      final shown = Completer<Store>();
      final networks = FriendNetworks(
        _Switch(peer),
        {},
        (core) => Store(core, clientId: 'switch'),
        shown.complete,
      );
      FriendProfile profile(String path, String endpoint) => (
        path: path,
        network: _network,
        endpoint: endpoint,
        account: '3' * 64,
      );
      final switching = networks.switchTo(
        profile('original', 'd' * 64),
        profile('other', _local),
        'e' * 64,
        '',
      );
      peer.lines.add(
        jsonEncode({
          'history_recovery': 'locked',
          'database': '1' * 64,
          'check': 'history',
          'required': 32 << 20,
        }),
      );
      await switching;
      final store = await shown.future;
      expect(store.historyRecovery?.status, RecoveryStatus.locked);
      expect(store.state.baseline, isFalse);
      expect(peer.others.map((line) => jsonDecode(line)['op']), ['snapshot']);
      store.decideRecovery(rebuild: false);
      await peer.close();
      await store.close();
    },
  );

  testWidgets('Unsupported rebuild offers a fresh folder without retrying', (
    tester,
  ) async {
    final peer = _Peer('synthetic');
    final store = Store(peer, clientId: 'synthetic');
    addTearDown(store.dispose);
    await tester.pumpWidget(
      LaliaApp(store: store, onRecoveryFolder: (_) async {}),
    );
    peer.lines.add(
      jsonEncode({
        'history_recovery': 'locked',
        'database': '1' * 64,
        'check': 'index',
        'required': 1024,
      }),
    );
    await tester.pumpAndSettle();
    await tester.tap(find.text('Continue'));
    peer.lines.add(
      jsonEncode({
        'history_recovery': 'failed',
        'check': 'unsupported',
        'required': 1024,
      }),
    );
    await peer.close();
    await tester.pumpAndSettle();
    expect(find.textContaining('can’t rebuild this profile'), findsOneWidget);
    expect(find.text('Choose an empty folder…'), findsOneWidget);
    expect(find.text('Continue'), findsNothing);
    expect(store.state.baseline, isFalse);
    await tester.pumpWidget(const SizedBox());
  });

  for (final action in ['Keep locked', 'Continue']) {
    testWidgets('History recovery: $action before opening drafts', (
      tester,
    ) async {
      final peer = _Peer('synthetic');
      final store = Store(peer, clientId: 'synthetic');
      addTearDown(store.dispose);
      await tester.pumpWidget(LaliaApp(store: store));
      peer.lines.add(
        jsonEncode({
          'history_recovery': 'locked',
          'database': '1' * 64,
          'check': 'index',
          'required': 32 << 20,
        }),
      );
      await tester.pump();
      await tester.pump();
      expect(find.text('History locked'), findsOneWidget);
      expect(
        find.textContaining('message index couldn’t be verified'),
        findsOneWidget,
      );
      expect(store.state.baseline, isFalse);
      expect(peer.draftDatabase, isNull);
      await tester.tap(find.text(action));
      store.decideRecovery(rebuild: true);
      await tester.pump();
      expect(
        peer.others
            .where((line) => line.contains('history_recovery'))
            .map(jsonDecode),
        [
          {
            'history_recovery': action == 'Continue' ? 'continue' : 'keep',
            'database': '1' * 64,
          },
        ],
      );
      if (action == 'Continue') {
        expect(find.text('Rebuilding history'), findsOneWidget);
        peer.lines.add(
          jsonEncode({'history_recovery': 'unverified', 'required': 32 << 20}),
        );
        await peer.close();
        await tester.pump();
        expect(
          find.textContaining('Keep this folder for recovery'),
          findsOneWidget,
        );
        expect(store.state.baseline, isFalse);
      } else {
        await peer.close();
        await tester.pump();
        expect(
          find.textContaining('original history is untouched'),
          findsOneWidget,
        );
        expect(store.state.baseline, isFalse);
      }
      await tester.pumpWidget(const SizedBox());
    });
  }

  late _Peer peer;
  late Store store;
  late StreamIterator<_Fields> requests;
  Future<_Fields> next() async {
    expect(await requests.moveNext(), isTrue);
    final request = requests.current;
    expect(request['network'], _network);
    expect(request['local'], _local);
    expect(request['database'], _database);
    return request;
  }

  Future<void> start({bool rebuild = false, bool held = false}) async {
    final dir = Directory.systemTemp.createTempSync('draft-pipe-');
    addTearDown(() => dir.deleteSync(recursive: true));
    peer = _Peer(dir.path);
    requests = StreamIterator(peer.requests.stream);
    store = Store(peer, clientId: 'synthetic');
    addTearDown(() async {
      await requests.cancel();
      await peer.close();
      await store.close();
    });
    if (rebuild) {
      peer.lines.add(
        jsonEncode({
          'history_recovery': 'locked',
          'database': '1' * 64,
          'check': 'history',
          'required': 32 << 20,
        }),
      );
      await until(
        store,
        (_) => store.historyRecovery?.status == RecoveryStatus.locked,
      );
      store.decideRecovery(rebuild: true);
      peer.lines.add(
        jsonEncode({
          'history_recovery': 'restored',
          'backup': '/private/original',
        }),
      );
    }
    peer.push(1, held: held);
    expect((await next())['batch'], 'read');
  }

  test('History recovery opens drafts only on the new generation', () async {
    await start(rebuild: true);
    expect(store.state.baseline, isFalse);
    expect(store.historyRecovery?.backup, '/private/original');
    peer.lines.add(
      jsonEncode({
        'draft_reply': 1,
        'generation': '2' * 64,
        'entries': [
          [_chat, '', _body(_entry(_chat, 'recovered'))],
        ],
      }),
    );
    await until(store, (s) => s.baseline);
    expect(store.state.conv(_chat).draft, 'recovered');
  });

  test('Reopening a hold allows draft editing but not submissions', () async {
    await start(held: true);
    peer.lines.add(
      jsonEncode({
        'draft_reply': 1,
        'generation': '2' * 64,
        'entries': [
          [_chat, '', _body(_entry(_chat, 'recovered'))],
        ],
      }),
    );
    await until(store, (s) => s.baseline);
    expect(store.state.conv(_chat).draft, 'recovered');
    store.dispatch(const SelectChat(_chat));
    expect(store.state.canCompose(_chat), isTrue);
    expect(store.state.canSubmit(_chat), isFalse);
    store.dispatch(const DraftChanged(_chat, '/nick private', 0, 0));
    expect(store.state.canSubmit(_chat), isFalse);
    expect((await next())['batch'], {
      'save': {
        'generation': '2' * 64,
        'changes': [
          [_chat, '', _body(_entry(_chat, '/nick private'))],
        ],
      },
    });
    peer.lines.add(jsonEncode({'draft_reply': 2, 'generation': '3' * 64}));
    expect(await store.flushDrafts(), isTrue);
    expect(peer.others.join(), isNot(contains('submit')));
  });

  test(
    'Fresh sign-in keeps the original held even if a source is ready',
    () async {
      await start(held: true);
      peer.lines.add(
        jsonEncode({'draft_reply': 1, 'generation': '2' * 64, 'entries': []}),
      );
      peer.push(2, held: true, ready: true);
      await until(store, (s) => s.core.recoveryReady);
      expect(await store.requestExit(forSetup: true, keepHeld: true), isTrue);
      expect(peer.others.last, '{"op":"keep_held"}');
      expect(peer.lines.isClosed, isTrue);
    },
  );

  testWidgets(
    'Linked recovery copies literal text without sending or replacing a draft',
    (tester) async {
      final peer = _Peer('synthetic');
      var generation = 0;
      final store = Store(
        peer,
        clientId: 'synthetic',
        drafts: NetworkDrafts(
          PeerDraftStorage(
            (batch) async => {
              'generation': (++generation).toRadixString(16).padLeft(64, '0'),
              if (batch == 'read')
                'entries': [
                  [_chat, '', _body(_entry(_chat, 'current'))],
                ],
            },
          ),
        ),
      );
      await tester.pumpWidget(LaliaApp(store: store));
      peer.push(1, linked: true);
      await tester.pumpAndSettle();
      expect(find.textContaining('Remove the old device'), findsOneWidget);
      expect(store.state.conv(_chat).draft, 'current');
      await tester.tap(find.text('Review drafts'));
      await tester.pumpAndSettle();
      expect(find.text('private note'), findsOneWidget);
      expect(find.text('unsent Safe text'), findsOneWidget);
      expect(find.text('Copy to draft'), findsNWidgets(2));
      await tester.tap(find.text('Copy to draft').first);
      await tester.pumpAndSettle();
      final c = store.state.conv(_chat);
      expect(c.draft, '//nick restored');
      expect(c.otherDrafts.single.text, 'current');
      expect(c.composer.postId, isNull);
      expect(peer.others.join(), isNot(contains('submit')));
      store.dispatch(const Submit(_chat));
      await tester.pumpAndSettle();
      final command = peer.others
          .map(jsonDecode)
          .singleWhere((row) => row['op'] == 'submit');
      expect(command['text'], '/nick restored');
      expect(command['chat'], _chat);
      await tester.pumpWidget(const SizedBox());
    },
  );

  testWidgets('Discard waits for confirmation and a fresh peer snapshot', (
    tester,
  ) async {
    final peer = _Peer('synthetic');
    final store = Store(
      peer,
      clientId: 'synthetic',
      drafts: NetworkDrafts(
        PeerDraftStorage((_) async => {'generation': '2' * 64, 'entries': []}),
      ),
    );
    await tester.pumpWidget(LaliaApp(store: store));
    peer.push(1, linked: true, unreadable: true);
    await tester.pumpAndSettle();
    expect(find.textContaining('Remove the old device'), findsOneWidget);
    expect(find.textContaining('dddddddd…'), findsNothing);
    await tester.tap(find.text('Review drafts'));
    await tester.pumpAndSettle();
    Future<void> tap(String label) async {
      final button = find.text(label);
      await tester.ensureVisible(button);
      await tester.tap(button);
      await tester.pumpAndSettle();
    }

    await tap('Discard recovered copies…');
    await tap('Keep copies');
    expect(peer.others.join(), isNot(contains('discard_recovered')));
    await tap('Discard recovered copies…');
    await tap('Confirm discard');
    final command = jsonDecode(peer.others.last);
    expect(command['op'], 'discard_recovered');
    expect(command['review'], 'f' * 64);
    expect(find.text('private note'), findsOneWidget);
    peer.push(2);
    await tester.pumpAndSettle();
    expect(find.text('private note'), findsNothing);
    expect(find.text('Review drafts'), findsNothing);
    await tester.pumpWidget(const SizedBox());
  });

  testWidgets(
    'An unavailable source and unreadable archive have distinct notices',
    (tester) async {
      final peer = _Peer('synthetic');
      final store = Store(
        peer,
        clientId: 'synthetic',
        drafts: NetworkDrafts(
          PeerDraftStorage(
            (_) async => {'generation': '2' * 64, 'entries': []},
          ),
        ),
      );
      await tester.pumpWidget(LaliaApp(store: store));
      peer.push(1, missed: true);
      await tester.pumpAndSettle();
      expect(find.textContaining('original folder changed'), findsOneWidget);
      expect(find.text('Review drafts'), findsOneWidget);
      peer.push(2, unreadable: true);
      await tester.pumpAndSettle();
      expect(
        find.textContaining('couldn’t read some recovered copies'),
        findsOneWidget,
      );
      expect(find.text('Review drafts'), findsNothing);
      await tester.pumpWidget(const SizedBox());
    },
  );

  test('Transferred composers cannot retry the old device’s post', () async {
    await start();
    final digest = sha256.convert(
      utf8.encode(jsonEncode([_chat, 'old', 'pending', null])),
    );
    final copy = _body({
      'chat': _chat,
      'drafts': [
        [
          'pending',
          2,
          4,
          null,
          ['later', 7],
          ['lalia.post', 'old', '$digest'],
        ],
      ],
    });
    peer.lines.add(
      jsonEncode({
        'draft_reply': 1,
        'generation': '1' * 64,
        'entries': [
          [
            _chat,
            '',
            _body({
              'required': ['linkedDraft'],
              'copy': copy,
            }),
          ],
        ],
      }),
    );
    await until(store, (s) => s.baseline);
    final draft = store.state.conv(_chat).composer;
    expect(draft.draft, (text: 'pending', base: 2, extent: 4, quote: null));
    expect(draft.tail, [
      ['later', 7],
    ]);
    expect(draft.postId, isNull);
    expect(peer.others.join(), isNot(contains('submit')));
  });

  test(
    'A transferred note preserves both edits without a retry token',
    () async {
      await start();
      final pending = _body({
        'chat': _chat,
        'id': 'notes',
        'kept': [],
        'seen': 0,
        'revision': 0,
        'last_edit': null,
        'committed': '',
        'base': '',
        'draft': 'ab',
        'ours': [-1, -1],
        'anchor': 2,
        'head': 2,
        'sent': 'a',
        'from': [-1],
        'since': [0, -1],
        'seq': 3,
        'known': true,
        'token': 'previous',
        'extra': 17,
      });
      peer.lines.add(
        jsonEncode({
          'draft_reply': 1,
          'generation': '1' * 64,
          'entries': [
            [
              _chat,
              'notes',
              _body({
                'required': ['linkedNote'],
                'copy': pending,
              }),
            ],
          ],
        }),
      );
      await until(store, (s) => s.baseline);
      final saved = store.unavailableDrafts.single;
      expect(saved.sent, isNull);
      expect(saved.text, 'ab');
      expect(saved.kept, ['a']);
      final batch = (await next())['batch'];
      expect(batch, {
        'save': {
          'generation': '1' * 64,
          'changes': [
            [
              _chat,
              'notes',
              _body({
                'extra': 17,
                'chat': _chat,
                'id': 'notes',
                'kept': ['a', 'ab'],
              }),
            ],
          ],
        },
      });
      peer.lines.add(jsonEncode({'draft_reply': 2, 'generation': '2' * 64}));
      expect(await store.flushDrafts(), isTrue);
      expect(peer.others.join(), isNot(contains('"edit"')));
    },
  );

  test(
    'A preview does not hide a disk refusal before writer handoff',
    () async {
      final dir = await Directory.systemTemp.createTemp('lalia-preview');
      addTearDown(() => dir.delete(recursive: true));
      final script = File('${dir.path}/peer.sh');
      final page = jsonEncode({
        'rev': 1,
        'network_id': _network,
        'local_endpoint': _local,
        'draft_database': _database,
        'online': false,
        'routes': <String, Object?>{},
        'opening_pane': _chat,
        'pane_layout': {
          'focus': _chat,
          'panes': [
            {'chat': _chat, 'column': 0, 'weight': 1, 'selected': true},
          ],
        },
        'chats': [generalChannel.toJson()],
        'rows': [],
      });
      for (final (code, message) in [
        (6, DiskFull.message),
        (7, DiskIoFailure.message),
      ]) {
        await script.writeAsString("read -r line\necho '$page'\nexit $code\n");
        final peer = await ProcessCore.start('/bin/sh', stateFile: script.path);
        final pages = <Snapshot>[];
        peer.opening.listen(pages.add);
        final store = Store(peer, clientId: 'synthetic');
        await until(store, (s) => s.coreStopped != null);
        expect(pages, hasLength(1));
        expect(store.state.coreStopped, message);
        expect(store.openingLayout, isNull);
        store.dispose();
        expect(await peer.close(), code);
      }
    },
    skip: !Platform.isLinux,
  );

  test('Recovery waits for the exit status after EOF', () async {
    final dir = await Directory.systemTemp.createTemp('lalia-exit');
    addTearDown(() => dir.delete(recursive: true));
    final script = File('${dir.path}/peer.sh');
    for (final (code, outcome) in [
      (0, completes),
      (
        1,
        throwsA(
          isA<CoreFailure>().having(
            (e) => e.reason,
            'reason',
            contains('reopen'),
          ),
        ),
      ),
      (6, throwsA(isA<DiskFull>())),
      (7, throwsA(isA<DiskIoFailure>())),
    ]) {
      await script.writeAsString(
        'while read -r line; do :; done\nexit $code\n',
      );
      final peer = await ProcessCore.start('/bin/sh', stateFile: script.path);
      await expectLater(peer.finishRecovery(), outcome);
    }
  }, skip: !Platform.isLinux);

  testWidgets('Failed recovery publication keeps the error on screen', (
    tester,
  ) async {
    final peer = _Peer('synthetic')..publicationError = const DiskIoFailure();
    final store = Store(
      peer,
      clientId: 'synthetic',
      drafts: NetworkDrafts(
        PeerDraftStorage((_) async => {'generation': '2' * 64, 'entries': []}),
      ),
    );
    var reopened = false;
    await tester.pumpWidget(
      LaliaApp(store: store, onReconnectVoice: () => reopened = true),
    );
    peer.push(1, held: true, ready: true);
    await tester.pumpAndSettle();
    await tester.tap(find.text('Resume chat'));
    await tester.pumpAndSettle();
    expect(tester.takeException(), isA<DiskIoFailure>(), reason: 'for the log');
    expect(peer.lines.isClosed, isTrue);
    expect(reopened, isFalse);
    expect(find.text(DiskIoFailure.message), findsOneWidget);
    await tester.pumpWidget(const SizedBox());
  });

  testWidgets(
    'Home-only recovery warns about unsynced blocks after reopening',
    (tester) async {
      final peer = _Peer('synthetic');
      final store = Store(
        peer,
        clientId: 'synthetic',
        drafts: NetworkDrafts(
          PeerDraftStorage(
            (_) async => {'generation': '2' * 64, 'entries': []},
          ),
        ),
      );
      await tester.pumpWidget(LaliaApp(store: store));
      peer.push(1, homeRecovered: true);
      await tester.pumpAndSettle();
      final warning = find.textContaining(
        'Some people you blocked on this device',
      );
      expect(warning, findsOneWidget);
      expect(find.textContaining('redo deletions'), findsOneWidget);
      expect(find.text('Resume chat'), findsNothing);
      await tester.tap(find.text('Dismiss recovery warning'));
      await tester.pump();
      final dismissal = jsonDecode(peer.others.last);
      expect(dismissal['op'], 'dismiss_home_notice');
      expect(dismissal['database'], _database);
      expect(warning, findsOneWidget);
      peer.push(2);
      await tester.pumpAndSettle();
      expect(warning, findsNothing);
      expect(find.text('Dismiss recovery warning'), findsNothing);
      await tester.pumpWidget(const SizedBox());
    },
  );

  testWidgets('A held profile always offers fresh-folder sign-in', (
    tester,
  ) async {
    final peer = _Peer('synthetic');
    final store = Store(
      peer,
      clientId: 'synthetic',
      drafts: NetworkDrafts(
        PeerDraftStorage((_) async => {'generation': '2' * 64, 'entries': []}),
      ),
    );
    final folders = <String>[];
    var reopened = false;
    tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(
      desktopPaths,
      (_) async => '/fresh',
    );
    await tester.pumpWidget(
      LaliaApp(
        store: store,
        onRecoveryFolder: (path) async {
          folders.add(path);
          if (folders.length == 2) throw StateError('"/fresh" is broken');
        },
        onReconnectVoice: () => reopened = true,
      ),
    );
    peer.push(1, held: true);
    await tester.pump();
    await tester.pump();
    expect(find.textContaining('Restored from a damaged copy'), findsOneWidget);
    expect(find.textContaining('redo blocks or deletions'), findsOneWidget);
    await tester.tap(find.text('Sign in to a new folder…'));
    await tester.pump();
    expect(folders, ['/fresh']);
    peer.push(2, held: true, signIn: true, ready: true);
    await tester.pumpAndSettle();
    expect(find.textContaining('lost its signing history'), findsOneWidget);
    expect(
      find.textContaining('Only your unsent Safe messages'),
      findsOneWidget,
    );
    expect(find.text('Resume chat'), findsNothing);
    expect(find.text('Sign in to a new folder…'), findsOneWidget);
    peer.push(3, held: true, ready: true);
    await tester.pumpAndSettle();
    expect(find.textContaining('redo blocks or deletions'), findsOneWidget);
    await tester.tap(find.text('Sign in to a new folder…'));
    await tester.pumpAndSettle();
    expect(find.textContaining('Couldn’t open that folder'), findsOneWidget);
    expect(tester.takeException(), isStateError, reason: 'for the log');
    await tester.tap(find.text('Resume chat'));
    await tester.pump();
    expect(reopened, isTrue);
    expect(peer.lines.isClosed, isTrue);
    await tester.pumpWidget(const SizedBox());
  });

  test(
    'push during open, typing during save and switch during final write',
    () async {
      await start();
      peer.push(2);
      expect(store.state.baseline, isFalse);
      peer.lines.add(
        jsonEncode({
          'draft_reply': 1,
          'generation': '1' * 64,
          'entries': [
            [_chat, '', _body(_entry(_chat, 'private'))],
            [
              _chat,
              'note',
              _body({
                'chat': _chat,
                'id': 'note',
                'kept': ['unopened'],
              }),
            ],
            ['#broken', '', _body(_entry(_chat, 'wrong chat'))],
            [
              '#duplicate',
              '',
              base64Encode(
                utf8.encode(
                  '{"chat":"a","chat":"#duplicate","drafts":[["",0,0,null]]}',
                ),
              ),
            ],
          ],
        }),
      );
      await until(store, (s) => s.core.rev == 2);
      expect(store.draftWarning, isNotNull);
      expect(store.draftError, isNull);
      expect(store.state.conv(_chat).draft, 'private');
      store.dispatch(const SelectChat(_chat));
      store.dispatch(const DraftChanged(_chat, 'one', 0, 0));
      expect((await next())['batch'], {
        'save': {
          'generation': '1' * 64,
          'changes': [
            [_chat, '', _body(_entry(_chat, 'one'))],
          ],
        },
      });
      store.dispatch(const DraftChanged(_chat, 'two', 0, 0));
      final switching = store.requestExit(forSetup: true);
      peer.lines.add(jsonEncode({'draft_reply': 2, 'generation': '2' * 64}));
      expect((await next())['batch'], {
        'save': {
          'generation': '2' * 64,
          'changes': [
            [_chat, '', _body(_entry(_chat, 'two'))],
          ],
        },
      });
      expect(store.state.conv(_chat).draft, 'two');
      expect(peer.lines.isClosed, isFalse);
      peer.lines.add(jsonEncode({'draft_reply': 3, 'generation': '3' * 64}));
      expect(await switching, isTrue);
      expect(peer.lines.isClosed, isTrue);
      expect(peer.others.join(), isNot(contains('submit')));
    },
  );

  for (final failure in ['exit', 'wrong request', 'missing generation']) {
    test('$failure releases startup without replacing a checkpoint', () async {
      await start();
      if (failure == 'exit') {
        await peer.lines.close();
      } else {
        peer.lines.add(
          jsonEncode({
            'draft_reply': failure == 'wrong request' ? 9 : 1,
            'entries': [],
          }),
        );
      }
      expect(await store.flushDrafts(), isFalse);
      expect(store.draftError, isNotNull);
      expect(await store.requestExit(forSetup: true), isFalse);
    });
  }

  test(
    'replace a damaged target without touching unknown required work',
    () async {
      final saved = <Object>[];
      const note = {
        'chat': _chat,
        'id': 'one',
        'kept': ['offline'],
        'future': true,
      };
      final writer = PeerDraftStorage((batch) async {
        if (batch == 'read') {
          return {
            'generation': '1' * 64,
            'entries': [
              [_chat, '', '/w=='],
              [_chat, 'one', _body(note)],
              [
                '#future',
                '',
                _body({
                  'required': ['new'],
                }),
              ],
            ],
          };
        }
        saved.add(batch);
        return {'generation': '2' * 64};
      });
      await writer.open((
        networkId: _network,
        localEndpoint: _local,
        remoteEndpoint: null,
        simulated: false,
      ));
      final entry = _entry(_chat, 'replacement');
      await writer.replace(
        DraftCheckpoint(
          chats: [entry, _entry('#future', 'overwrite')],
          notes: const [note],
        ),
      );
      expect(saved.single, {
        'save': {
          'generation': '1' * 64,
          'changes': [
            [_chat, '', _body(entry)],
          ],
        },
      });
    },
  );

  test('a full disk leaves Send available with the same post ID', () async {
    await start();
    peer.lines.add(
      jsonEncode({'draft_reply': 1, 'generation': '1' * 64, 'entries': []}),
    );
    await until(store, (s) => s.baseline);
    store.dispatch(const SelectChat(_chat));
    store.dispatch(const DraftChanged(_chat, 'again', 5, 5));
    await next();
    store.dispatch(const Submit(_chat));
    peer.lines.add(
      jsonEncode({
        'draft_reply': 2,
        'failed': true,
        'full': true,
        'generation': '2' * 64,
      }),
    );
    expect(await store.flushDrafts(), isFalse);
    expect(store.canRetryDrafts, isTrue);
    List<_Fields> posts() => peer.others
        .map(jsonDecode)
        .whereType<_Fields>()
        .where((command) => command['op'] == 'submit')
        .toList();
    final first = posts().single;
    peer.push(2, refused: first['seq']);
    await until(store, (s) => s.core.rev == 2);
    expect(store.state.conv(_chat).draft, 'again');
    expect(store.state.canSubmit(_chat), isTrue);
    expect(posts(), hasLength(1));
    store.dispatch(const Submit(_chat));
    expect(await store.flushDrafts(), isFalse);
    expect(posts(), hasLength(2));
    expect(posts().last['id'], first['id']);
    expect(posts().last['text'], 'again');
  });

  test('a disk read failure is not a stale editor or a full disk', () async {
    final writer = PeerDraftStorage((_) async => {'failed': true, 'io': true});
    await expectLater(
      writer.open((
        networkId: _network,
        localEndpoint: _local,
        remoteEndpoint: null,
        simulated: false,
      )),
      throwsA(DraftFailure.io),
    );
  });

  test('disk-full retry reconciles reverted and removed drafts', () async {
    final saved = <Object>[];
    final original = _entry(_chat, 'original');
    final other = safeChannel.id;
    final writer = PeerDraftStorage((batch) async {
      if (batch == 'read') {
        return {
          'generation': '1' * 64,
          'entries': [
            [_chat, '', _body(original)],
          ],
        };
      }
      saved.add(batch);
      if (saved.length == 1) {
        return {'failed': true, 'full': true, 'generation': '2' * 64};
      }
      return {'generation': '3' * 64};
    });
    await writer.open((
      networkId: _network,
      localEndpoint: _local,
      remoteEndpoint: null,
      simulated: false,
    ));
    await expectLater(
      writer.replace(
        DraftCheckpoint(
          chats: [_entry(_chat, 'changed'), _entry(other, 'new')],
          notes: const [],
        ),
      ),
      throwsA(DraftFailure.full),
    );
    final current = DraftCheckpoint(chats: [original], notes: const []);
    await writer.replace(current);
    await writer.replace(current);
    expect(saved, hasLength(2));
    expect(saved.last, {
      'save': {
        'generation': '2' * 64,
        'changes': [
          [_chat, '', _body(original)],
          [other, '', null],
        ],
      },
    });
  });

  test('a protected composer blocks switching but not another save', () async {
    await start();
    peer.lines.add(
      jsonEncode({
        'draft_reply': 1,
        'generation': '1' * 64,
        'entries': [
          [
            _chat,
            '',
            _body({
              'required': ['later'],
            }),
          ],
        ],
      }),
    );
    await until(store, (s) => s.baseline);
    store.dispatch(const SelectChat(_chat));
    store.dispatch(const DraftChanged(_chat, 'not saved', 0, 0));
    expect(await store.flushDrafts(), isFalse);
    expect(store.unsavedDrafts, contains('newer Lalia'));
    expect(store.draftWarning, contains('newer Lalia'));
    final safe = safeChannel.id;
    store.dispatch(SelectChat(safe));
    store.dispatch(DraftChanged(safe, 'save me', 0, 0));
    expect((await next())['batch'], {
      'save': {
        'generation': '1' * 64,
        'changes': [
          [safe, '', _body(_entry(safe, 'save me'))],
        ],
      },
    });
    peer.lines.add(jsonEncode({'draft_reply': 2, 'generation': '2' * 64}));
    expect(await store.requestExit(forSetup: true), isFalse);
    expect(peer.lines.isClosed, isFalse);
    expect(store.draftError, isNull);
    store.dispatch(const Escape());
    store.dispatch(const SelectChat(_chat));
    store.dispatch(const DraftChanged(_chat, '', 0, 0));
    expect(await store.flushDrafts(), isTrue);
    expect(store.unsavedDrafts, isNull);
  });

  test('a damaged entry warns until its replacement is acknowledged', () async {
    await start();
    peer.lines.add(
      jsonEncode({
        'draft_reply': 1,
        'generation': '1' * 64,
        'entries': [
          [_chat, '', '/w=='],
        ],
      }),
    );
    await until(store, (s) => s.baseline);
    store.dispatch(const SelectChat(_chat));
    store.dispatch(const DraftChanged(_chat, 'replacement', 0, 0));
    await next();
    expect(store.draftWarning, isNotNull);
    peer.lines.add(jsonEncode({'draft_reply': 2, 'generation': '2' * 64}));
    expect(await store.flushDrafts(), isTrue);
    expect(store.draftWarning, isNull);
  });

  property('the committed delta reconstructs every target across reopen', (
    tc,
  ) async {
    final model = <String, String>{};
    final disk = <String, String>{};
    var generation = 0;
    String token() => generation.toRadixString(16).padLeft(64, '0');
    Future<_Fields> exchange(Object batch) async {
      if (batch == 'read') {
        generation++;
        return {
          'generation': token(),
          'entries': [
            for (final e in disk.entries) [e.key, '', e.value],
          ],
        };
      }
      if (batch case {
        'save': {
          'generation': final String previous,
          'changes': final List<Object?> changes,
        },
      }) {
        expect(previous, token());
        expect(changes, hasLength(1));
        for (final change in changes) {
          if (change case [final String chat, '', final String? body]) {
            if (body == null) {
              disk.remove(chat);
            } else {
              disk[chat] = body;
            }
          } else {
            fail('unexpected target');
          }
        }
      } else {
        fail('unexpected request');
      }
      generation++;
      return {'generation': token()};
    }

    Future<PeerDraftStorage> reopen() async {
      final writer = PeerDraftStorage(exchange);
      await writer.open((
        networkId: _network,
        localEndpoint: _local,
        remoteEndpoint: null,
        simulated: false,
      ));
      return writer;
    }

    var writer = await reopen();
    for (var i = 0; i < 6; i++) {
      final chat = '#${tc.draw(integers(min: 1, max: 3))}';
      if (tc.draw(booleans())) {
        model.remove(chat);
      } else {
        model[chat] = 'edit $i 🍃';
      }
      await writer.replace(
        DraftCheckpoint(
          chats: [for (final e in model.entries) _entry(e.key, e.value)],
        ),
      );
      expect(disk, {
        for (final e in model.entries) e.key: _body(_entry(e.key, e.value)),
      });
      if (tc.draw(booleans())) writer = await reopen();
    }
  }, testCases: 24);
}
