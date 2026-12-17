import 'dart:async';
import 'dart:io';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:hegeltest_flutter/hegeltest_flutter.dart';
import 'package:lalia/core/core.dart';
import 'package:lalia/core/process_core.dart';
import 'package:lalia/core/protocol.dart' show Command;
import 'package:lalia/core/setup.dart';
import 'package:lalia/ui/setup.dart';
import 'package:lalia/ui/setup_screen.dart';

import 'support/hegel.dart';

final local = 'ab' * 32;
final sender = 'cd' * 32;
final hash = 'a' * 64;

Fields base(Object? seq) => {
  'seq': seq,
  'rev': 1,
  'error': null,
  'simulated': false,
  'online': false,
  'rows': [],
  'docs': [],
  'chats': [],
};

Fields unpaired(Object? seq, {Fields? invite, String? reviewed}) => {
  ...base(seq),
  'setup': {
    'state': 'unpaired',
    'endpoint': local,
    'reviewed': reviewed,
    'invite': ?invite,
  },
};

Fields invite({
  List<String> addresses = const ['127.0.0.1:1'],
  String? relay,
  String? origin,
  Object? chats,
}) => {
  'sender': sender,
  'link_hash': hash,
  'addresses': addresses,
  'expired': false,
  'expires': 1800000000,
  'registration_origin': origin,
  'relay': relay,
  'chats': chats,
};

class Scripted implements SetupConnection {
  Scripted(this.answer);
  final Fields Function(Fields) answer;
  final output = StreamController<Fields>();
  final requests = <Fields>[];
  @override
  Stream<Fields> get replies => output.stream;
  @override
  void send(Fields request) {
    requests.add(request);
    output.add(answer(request));
  }

  @override
  void enterChat() => unawaited(output.close());

  @override
  Future<void> stop() => output.close();
}

Future<void> open(WidgetTester tester, Scripted peer) async {
  tester.view.physicalSize = const Size(700, 4000);
  tester.view.devicePixelRatio = 1;
  addTearDown(tester.view.reset);
  await tester.pumpWidget(
    MaterialApp(
      home: SetupScreen(connection: peer, onReady: () {}),
    ),
  );
  await tester.pumpAndSettle();
}

Future<void> press(WidgetTester tester, String key) async {
  await tester.tap(find.byKey(ValueKey(key)));
  await tester.pumpAndSettle();
}

List<String> shown(WidgetTester tester) => [
  for (final w in tester.widgetList<SelectableText>(
    find.byType(SelectableText),
  ))
    w.data ?? '',
  for (final w in tester.widgetList<Text>(find.byType(Text))) w.data ?? '',
];

final hostile = RegExp(
  r'[\x00-\x08\x0B-\x1F\x7F\u061C\u200E\u200F\u202A-\u202E]',
);

void main() {
  property('a hidden character in any review label or route blocks pairing', (
    tc,
  ) {
    final c = String.fromCharCode(
      tc.draw(
        sampled([
          ...List.generate(32, (i) => i),
          0x7f,
          0x061c,
          0x200b,
          0x200d,
          0xfe0f,
          0xfeff,
          0xe0061,
          0xd800,
          0x2800,
          0x200e,
          0x200f,
          0x2028,
          0x2029,
          ...List.generate(5, (i) => 0x202a + i),
          ...List.generate(4, (i) => 0x2066 + i),
        ]),
      ),
    );
    final n = tc.draw(integers(min: 1, max: 60));
    final value = '${'a' * n}$c${'b' * (64 - n - c.length)}';
    final room = {'id': 'id', 'name': 'مرحبا', 'kind': 'channel'};
    expect(Proposal.parse(invite(chats: [room])), isNotNull);
    for (final proposal in [
      invite(origin: 'https://$value.test'),
      invite(relay: 'https://relay.test/$value'),
      invite(addresses: ['10.0.0.1:22$c']),
      for (final k in room.keys)
        invite(
          chats: [
            {...room, k: value},
          ],
        ),
      for (final k in ['link_hash', 'sender', 'expires', 'expired'])
        {...invite(), k: value},
    ]) {
      expect(Proposal.parse(proposal), isNull);
    }
  });

  test('emoji sequences survive review only in display names', () {
    Proposal? review(String id, String name) => Proposal.parse(
      invite(
        chats: [
          {'id': id, 'name': name, 'kind': 'channel'},
        ],
      ),
    );

    final limit = '${'x' * 122}❤️';
    for (final name in ['❤️', 'Team 👩🏽‍💻', '👩🏾‍❤️‍👨🏻', limit]) {
      expect(review('#team', name)?.chats.single.name, name);
      expect(review(name, 'Team'), isNull, reason: name);
    }
    for (final bad in [
      '\ufe0f\u200d',
      '❤️\ufe0f',
      '👩🏽\ufe0f',
      '❤\ufe0e',
      '★\ufe0f',
      '7\ufe0f',
      'A\u200d💻',
      '🌱🏽\u200d💻',
      '👩🏽\u200dA',
      '👩\u200d\u200d💻',
      '❤️\u200d',
      '👩\u200b\u200d💻',
      '👩🏽‍💻\nTeam',
      '${limit}x',
    ]) {
      expect(review('#team', bad), isNull, reason: bad);
    }
  });

  property('visible labels survive review with each scope and address intact', (
    tc,
  ) {
    final name = String.fromCharCodes([
      for (var i = tc.draw(integers(min: 1, max: 20)); i > 0; i--)
        tc.draw(integers(min: 0x4e00, max: 0x9fff)),
    ]);
    final port = tc.draw(integers(min: 1, max: 65535));
    final addresses = ['192.168.0.1:$port', '[::1]:$port'];
    final review = Proposal.parse(
      invite(
        addresses: addresses,
        chats: [
          {'id': 'room', 'name': name, 'kind': 'channel'},
        ],
      ),
    );
    expect(review?.chats.single.name, name);
    expect(review?.addresses.map((r) => r.address), addresses);
    expect(review?.addresses.first.scope, contains('LAN'));
    expect(review?.addresses.last.scope, contains('Loopback'));
  });

  test('separate loopback, LAN, link-local, and non-routable addresses', () {
    for (final address in ['127.1.2.3', '[::1]', '[::ffff:127.0.0.1]']) {
      expect(routeScope('$address:42'), contains('Loopback'));
    }
    for (final address in [
      '10.0.0.1',
      '172.16.0.1',
      '172.31.255.255',
      '192.168.1.2',
      '[fc00::1]',
      '[fd00::1]',
    ]) {
      expect(routeScope('$address:42'), contains('Private network'));
    }
    for (final address in ['169.254.4.5', '[fe80::1%2]', '[febf::1]']) {
      expect(routeScope('$address:42'), contains('Link-local'));
    }
    for (final address in ['172.15.1.1', '172.32.1.1', '[2001:db8::1]']) {
      expect(routeScope('$address:42'), startsWith('Direct'));
    }
    for (final route in [
      '0.0.0.0:42',
      '[::]:42',
      '127.fake:42',
      '10.1.2.3:0',
      '[::1]:65536',
    ]) {
      expect(routeScope(route), isNull);
    }
  });

  testWidgets('R3 hostile invite strings are neutralised', (tester) async {
    final peer = Scripted(
      (r) => r['op'] == 'invite_inspect'
          ? unpaired(
              r['seq'],
              reviewed: hash,
              invite: invite(
                addresses: ['10.0.0.1:1\nRelay\nhttps://fake.test'],
                relay: 'https://r\u0000\u202eevil.test',
                origin: 'https://рф.test',
                chats: [
                  {
                    'id': '#x',
                    'name': 'fun\u202e\nRegistrar\nhttps://good.example',
                    'kind': 'channel',
                  },
                ],
              ),
            )
          : unpaired(r['seq']),
    );
    await open(tester, peer);
    await tester.enterText(
      find.byKey(const ValueKey('link')),
      'lalia:invite/x',
    );
    await press(tester, 'invite_inspect');
    final texts = shown(tester);
    final bad = texts.where(hostile.hasMatch).toList();
    final spoof = texts
        .where((t) => t.split('\n').any((l) => l == 'https://good.example'))
        .toList();
    final nonAscii = texts.where((t) => t.contains('рф')).toList();
    expect(bad, isEmpty);
    expect(spoof, isEmpty);
    expect(nonAscii, isEmpty);
    expect(find.byKey(const ValueKey('invite_accept')), findsNothing);
  });

  testWidgets('R3 LAN addresses are labelled', (tester) async {
    final peer = Scripted(
      (r) => r['op'] == 'invite_inspect'
          ? unpaired(
              r['seq'],
              reviewed: hash,
              invite: invite(addresses: ['192.168.1.9:4000']),
            )
          : unpaired(r['seq']),
    );
    await open(tester, peer);
    await tester.enterText(
      find.byKey(const ValueKey('link')),
      'lalia:invite/x',
    );
    await press(tester, 'invite_inspect');
    expect(
      shown(tester).where(
        (t) => RegExp(
          'LAN|local network|private network|this network',
          caseSensitive: false,
        ).hasMatch(t),
      ),
      isNotEmpty,
    );
  });

  testWidgets('R2 the created link can be copied once, then is dropped', (
    tester,
  ) async {
    final copies = <Object?>[];
    tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(
      SystemChannels.platform,
      (call) async {
        if (call.method == 'Clipboard.setData') copies.add(call.arguments);
        return null;
      },
    );
    final peer = Scripted(
      (r) => r['op'] == 'invite_create'
          ? {
              ...unpaired(r['seq']),
              'invite_created': {
                'link': 'lalia:invite/SECRET',
                'expires': 1800000000,
              },
            }
          : unpaired(r['seq']),
    );
    await open(tester, peer);
    await tester.enterText(find.byKey(const ValueKey('address')), '1.2.3.4:5');
    await press(tester, 'invite_create');
    await press(tester, 'copy');
    expect(copies, hasLength(1));
    if (find.byKey(const ValueKey('copy')).evaluate().isNotEmpty) {
      await press(tester, 'copy');
    }
    expect(copies, hasLength(1), reason: 'link still held after copying');
  });

  testWidgets('R2/R4 neither link nor backend error text is rendered', (
    tester,
  ) async {
    final handle = tester.ensureSemantics();
    final peer = Scripted(
      (r) => r['op'] == 'invite_inspect'
          ? {
              ...unpaired(r['seq']),
              'error': 'DIAGNOSTIC /home/x ${r['link']}',
              'error_kind': 'invalid_link',
            }
          : r['op'] == 'invite_create'
          ? {
              ...unpaired(r['seq']),
              'invite_created': {
                'link': 'lalia:invite/SECRET',
                'expires': 1800000000,
              },
            }
          : unpaired(r['seq']),
    );
    await open(tester, peer);
    await tester.enterText(
      find.byKey(const ValueKey('link')),
      'lalia:invite/TYPED',
    );
    final before = tester
        .binding
        .renderViews
        .first
        .owner!
        .semanticsOwner!
        .rootSemanticsNode!
        .toStringDeep();
    expect(before, isNot(contains('TYPED')), reason: 'typed link in semantics');
    await press(tester, 'invite_inspect');
    await tester.enterText(find.byKey(const ValueKey('address')), '1.2.3.4:5');
    await press(tester, 'invite_create');
    final tree = tester
        .binding
        .renderViews
        .first
        .owner!
        .semanticsOwner!
        .rootSemanticsNode!
        .toStringDeep();
    final all = '${shown(tester).join('|')}$tree';
    expect(all, isNot(contains('DIAGNOSTIC')));
    expect(all, isNot(contains('TYPED')));
    expect(all, isNot(contains('SECRET')));
    expect(find.byKey(const ValueKey('copy')), findsOneWidget);
    handle.dispose();
  });

  test('R7 an unknown chat kind does not end setup', () {
    var (ui, _) = setupStep(const SetupUi(), const Start());
    ui = setupStep(ui, Reply(unpaired(1))).$1;
    ui = setupStep(ui, const Inspect('lalia:invite/x')).$1;
    ui = setupStep(
      ui,
      Reply(
        unpaired(
          2,
          reviewed: hash,
          invite: invite(
            chats: [
              {'id': 'g', 'name': 'g', 'kind': 'group'},
            ],
          ),
        ),
      ),
    ).$1;
    expect(ui.stage, Stage.unpaired);
  });

  test('R5 a paired profile reporting storage_error can still open chat', () {
    var (ui, _) = setupStep(const SetupUi(), const Start());
    ui = setupStep(
      ui,
      Reply({...base(1), 'local_endpoint': local, 'storage_error': 'disk'}),
    ).$1;
    expect(ui.stage, Stage.paired);
  });

  testWidgets('Stop releases an unresponsive peer before reopening', (
    tester,
  ) async {
    final peer = Scripted((r) => unpaired(999));
    var attempts = 0;
    await tester.pumpWidget(
      MaterialApp(
        home: SetupScreen(
          connection: peer,
          onReady: () {},
          onRestart: () async {
            expect(peer.output.isClosed, isTrue);
            if (++attempts == 1) {
              throw const FileSystemException('not available');
            }
          },
        ),
      ),
    );
    await tester.pump();
    await press(tester, 'stop');
    expect(peer.output.isClosed, isTrue);
    expect(
      tester
          .widget<FilledButton>(find.byKey(const ValueKey('restart')))
          .onPressed,
      isNotNull,
    );
    await press(tester, 'restart');
    expect(find.textContaining('Could not reopen'), findsOneWidget);
    await press(tester, 'restart');
    expect(attempts, 2);
    expect(find.textContaining('Could not reopen'), findsNothing);
  });

  group('process prefix', () {
    late Directory dir;
    setUp(() async {
      dir = await Directory(
        '${Platform.environment['TMPDIR']}',
      ).createTemp('fakepeer-');
    });
    tearDown(() => dir.delete(recursive: true));
    Future<String> script(String body) async {
      final f = File('${dir.path}/peer.sh');
      await f.writeAsString('#!/bin/sh\n$body\n');
      final r = await Process.run('chmod', ['+x', f.path]);
      expect(r.exitCode, 0);
      return f.path;
    }

    test(
      'stop releases the profile even when the peer ignores TERM and EOF',
      () async {
        final core = await ProcessCore.start(
          await script(
            'trap "" TERM\nread l\necho \'{"seq":1}\'\nread l\nexec tail -f /dev/null',
          ),
          stateFile: '${dir.path}/p',
          pairing: true,
        );
        final received = core.setup!.replies.first;
        core.setup!.send({'op': 'snapshot', 'seq': 1});
        await received;
        await core.setup!.stop();
      },
    );

    test('malformed line ends the private stream and stops the peer', () async {
      final core = await ProcessCore.start(
        await script('read l; echo "not json"; read l'),
        stateFile: '${dir.path}/p',
        pairing: true,
      );
      final got = <Fields>[];
      final done = Completer<void>();
      core.setup!.replies.listen(got.add, onDone: done.complete);
      core.setup!.send({'op': 'snapshot', 'seq': 1});
      await done.future;
      expect(got, isEmpty);
      await expectLater(core.snapshots, emitsError(isA<CoreFailure>()));
    });

    test('EOF ends the private stream', () async {
      final core = await ProcessCore.start(
        await script('read l'),
        stateFile: '${dir.path}/p',
        pairing: true,
      );
      final done = Completer<void>();
      core.setup!.replies.listen((_) {}, onDone: done.complete);
      core.setup!.send({'op': 'snapshot', 'seq': 1});
      await done.future;
    });

    test('a late link after hand-off is not retained by the snapshot', () async {
      const snap =
          '{"rev":1,"seq":1,"error":null,"online":false,"chats":[],"rows":[],"docs":[],"local_endpoint":"x"';
      final core = await ProcessCore.start(
        await script(
          "read l; echo '$snap}'; read l; "
          "echo '$snap,\"invite_created\":{\"link\":\"lalia:invite/SECRET\",\"expires\":1},"
          "\"setup\":{\"state\":\"unpaired\",\"endpoint\":\"x\",\"reviewed\":null,\"invite\":{\"sender\":\"SECRET2\"}}}'; read l",
        ),
        stateFile: '${dir.path}/p',
        pairing: true,
      );
      final lines = StreamIterator(core.setup!.replies);
      core.setup!.send({'op': 'snapshot', 'seq': 1});
      expect(await lines.moveNext(), isTrue);
      core.setup!.enterChat();
      final next = core.snapshots.first;
      core.send(const Command.snapshot(), 1);
      final s = await next;
      expect('$s${s.toJson()}', isNot(contains('SECRET')));
      await core.close();
    });
  });
}
