import 'dart:async';
import 'dart:io';

import 'package:flutter/foundation.dart';
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:hegeltest_flutter/hegeltest_flutter.dart';
import 'package:lalia/core/process_core.dart';
import 'package:lalia/core/protocol.dart' show Command;
import 'package:lalia/core/setup.dart';
import 'package:lalia/ui/setup.dart';
import 'package:lalia/ui/setup_screen.dart';

import 'support/hegel.dart';
import 'support/reference_setup.dart';

class _Connection implements SetupConnection {
  final machine = ReferenceSetup();
  final output = StreamController<Fields>();
  final requests = <Fields>[];
  @override
  Stream<Fields> get replies => output.stream;
  @override
  void send(Fields request) {
    requests.add(request);
    output.add(machine.answer(request));
  }

  @override
  void enterChat() => unawaited(output.close());

  @override
  Future<void> stop() => output.close();
}

void main() {
  property(
    'only the current review and independent matching decisions can pair',
    (tc) {
      final machine = ReferenceSetup();
      var ui = const SetupUi();
      const bind = '127.0.0.1:48101';
      final sender = ReferenceSetup.sender;
      String? last;
      var seq = 0;
      for (var i = 0; i < 30 && !machine.paired; i++) {
        final link = tc.draw(sampled([...ReferenceSetup.links.keys, 'wrong']));
        final id = tc.draw(sampled([sender, ReferenceSetup.local, '']));
        final trusted = tc.draw(
          sampled([
            null,
            'none',
            ReferenceSetup.origin,
            '',
            'https://other.test',
          ]),
        );
        final address = tc.draw(sampled([bind, '']));
        final hash = tc.draw(booleans()) ? ui.review?.hash ?? '' : '0' * 64;
        final event = i == 0
            ? const Start()
            : tc.draw(
                sampled<SetupEvent>([
                  Inspect(link),
                  Accept(hash, id, trusted, address),
                  const Create(address: bind),
                ]),
              );
        final (pending, effect) = setupStep(ui, event);
        final permitted =
            last != null &&
            last != 'lalia:invite/expired' &&
            hash == ReferenceSetup.links[last] &&
            id == sender &&
            address == bind &&
            trusted ==
                (last == 'lalia:invite/demo' ? null : ReferenceSetup.origin);
        if (event is Accept) expect(effect is Send, permitted);
        if (effect is! Send) {
          ui = pending;
          continue;
        }
        expect(effect.fields['seq'], ++seq);
        if (event is Inspect) {
          last = ReferenceSetup.links.containsKey(link) ? link : null;
          expect(pending.review, isNull);
        }
        if (event is Accept) {
          expect(effect.fields, {
            'op': 'invite_accept',
            'seq': seq,
            'link_hash': hash,
            'expected_sender': id,
            'trusted_origin': trusted,
            'bind': bind,
          });
        }
        final answer = machine.answer(effect.fields);
        expect(setupStep(pending, Inspect(link)), (pending, null));
        expect(setupStep(pending, Reply({...answer, 'seq': seq - 1})), (
          pending,
          null,
        ));
        final (next, action) = setupStep(pending, Reply(answer));
        expect(action is ShowLink, event is Create);
        expect(setupStep(next, Reply(answer)), (next, null));
        ui = next;
        if (machine.paired) {
          expect(ui.stage, Stage.accepted);
          if (action is! Send) fail('Expected a fresh snapshot after pairing');
          expect(action.fields['op'], 'snapshot');
          ui = setupStep(ui, Reply(machine.answer(action.fields))).$1;
          expect(ui.stage, Stage.paired);
        } else {
          expect(ui.review?.hash, ReferenceSetup.links[last]);
        }
      }
    },
  );

  test('a malformed or miscorrelated proposal cannot enable acceptance', () {
    final peer = ReferenceSetup();
    final (starting, _) = setupStep(const SetupUi(), const Start());
    final ready = setupStep(
      starting,
      Reply(peer.answer({'op': 'snapshot', 'seq': 1})),
    ).$1;
    final (waiting, _) = setupStep(ready, const Inspect('lalia:invite/demo'));
    final reply = peer.answer({
      'op': 'invite_inspect',
      'link': 'lalia:invite/demo',
      'seq': 2,
    });
    if (reply['setup'] case {
      'invite': Fields invite,
      'reviewed': String hash,
    }) {
      for (final broken in [
        {...invite, 'link_hash': '0' * 64},
        {...invite}..remove('registration_origin'),
        {...invite, 'chats': []},
      ]) {
        final invalid = {
          ...reply,
          'setup': {
            'state': 'unpaired',
            'endpoint': ReferenceSetup.local,
            'reviewed': hash,
            'invite': broken,
          },
        };
        final (next, effect) = setupStep(waiting, Reply(invalid));
        expect(next.stage, Stage.unpaired);
        expect(next.problem, 'invalid_policy');
        expect(next.busy, isFalse);
        expect(next.review, isNull);
        expect(effect, isNull);
      }
    } else {
      fail('missing inspection');
    }
  });

  testWidgets(
    'narrow pairing requires typing both decisions and clears the private link',
    (tester) async {
      tester.view.physicalSize = const Size(340, 680);
      tester.view.devicePixelRatio = 1;
      addTearDown(tester.view.reset);
      final peer = _Connection();
      var ready = false;
      await tester.pumpWidget(
        MaterialApp(
          home: SetupScreen(connection: peer, onReady: () => ready = true),
        ),
      );
      await tester.pumpAndSettle();
      Finder field(String key) => find.byKey(ValueKey(key));
      Future<void> press(String key) async {
        await tester.ensureVisible(field(key));
        await tester.pumpAndSettle();
        await tester.tap(field(key));
        await tester.pumpAndSettle();
      }

      await tester.enterText(field('link'), 'lalia:invite/registered');
      await press('invite_inspect');
      for (final key in ['link', 'expected_sender', 'trusted_origin']) {
        expect(tester.widget<TextField>(field(key)).controller!.text, isEmpty);
      }
      await press('invite_accept');
      expect(peer.requests, hasLength(2));
      await tester.enterText(field('expected_sender'), ReferenceSetup.sender);
      await press('no_registration');
      await press('invite_accept');
      expect(peer.requests, hasLength(2));
      await press('no_registration');
      await tester.enterText(field('trusted_origin'), ReferenceSetup.origin);
      await tester.enterText(field('bind'), '127.0.0.1:48101');
      await press('invite_accept');
      expect(peer.requests.last['op'], 'snapshot');
      expect(ready, isFalse);
      await press('invite_create');
      expect(peer.requests.last['policy'], isNull);
      expect(field('copy'), findsOneWidget);
      expect(find.textContaining('lalia:invite/simulated/'), findsNothing);
      await press('chat');
      expect(ready, isTrue);
    },
  );

  testWidgets('source and notices are available before pairing', (
    tester,
  ) async {
    final ready = Completer<void>();
    LicenseRegistry.addLicense(() async* {
      await ready.future;
      yield const LicenseEntryWithLineBreaks(['example'], 'Package notice');
    });
    addTearDown(LicenseRegistry.reset);
    final peer = _Connection();
    await tester.pumpWidget(
      MaterialApp(
        home: SetupScreen(
          connection: peer,
          onReady: () => fail('Entered chat'),
        ),
      ),
    );
    await tester.pumpAndSettle();
    final entry = find.text('Licenses and source');
    await tester.ensureVisible(entry);
    await tester.pumpAndSettle();
    await tester.tap(entry);
    await tester.pumpAndSettle();
    expect(find.text('Loading licenses…'), findsOneWidget);
    expect(find.textContaining('missing Lalia’s license text'), findsNothing);
    expect(find.textContaining('ending in -src.tar.gz'), findsOneWidget);
    expect(
      find.textContaining('materials/notices/THIRD-PARTY.txt'),
      findsOneWidget,
    );
    ready.complete();
    await tester.pumpAndSettle();
    expect(find.text('Loading licenses…'), findsNothing);
    expect(find.textContaining('missing Lalia’s license text'), findsOneWidget);
    expect(find.text('example'), findsOneWidget);
    expect(find.text('Read AGPL-3.0-or-later'), findsNothing);
    await tester.tap(find.text('Back'));
    await tester.pumpAndSettle();
    expect(find.text('Pair this device'), findsOneWidget);
    expect(peer.requests, hasLength(1));
  });

  testWidgets('keyboard alone reaches review, both decisions and chat', (
    tester,
  ) async {
    final peer = _Connection();
    var ready = false;
    await tester.pumpWidget(
      MaterialApp(
        home: SetupScreen(connection: peer, onReady: () => ready = true),
      ),
    );
    await tester.pumpAndSettle();
    Future<void> key(LogicalKeyboardKey key) async {
      await tester.sendKeyEvent(key);
      await tester.pumpAndSettle();
    }

    Future<void> tabTo(String name) async {
      final target = find.byKey(ValueKey(name));
      expect(target, findsOneWidget);
      final seen = <FocusNode?>{};
      while (seen.add(primaryFocus)) {
        final context = primaryFocus?.context;
        if (context != null &&
            find
                .descendant(
                  of: target,
                  matching: find.byElementPredicate(
                    (element) => element == context,
                  ),
                  matchRoot: true,
                )
                .evaluate()
                .isNotEmpty) {
          return;
        }
        await key(LogicalKeyboardKey.tab);
      }
      fail('Tab traversal skipped $name');
    }

    Future<void> type(String name, String text) async {
      await tabTo(name);
      expect(tester.testTextInput.hasAnyClients, isTrue);
      tester.testTextInput.enterText(text);
      await tester.pumpAndSettle();
    }

    await type('link', ReferenceSetup.demo);
    await tester.testTextInput.receiveAction(TextInputAction.done);
    await tester.pumpAndSettle();
    await type('expected_sender', ReferenceSetup.sender);
    await tabTo('no_registration');
    await key(LogicalKeyboardKey.space);
    expect(find.byKey(const ValueKey('trusted_origin')), findsNothing);
    await type('bind', ReferenceSetup.bind);
    await tester.testTextInput.receiveAction(TextInputAction.done);
    await tester.pumpAndSettle();
    expect(peer.machine.paired, isTrue);
    expect(ready, isFalse);
    await tabTo('chat');
    await key(LogicalKeyboardKey.enter);
    expect(ready, isTrue);
  });

  for (final simulated in [false, true]) {
    final variable = simulated ? 'LALIA_CORE' : 'LALIA_PEER';
    final executable = Platform.environment[variable];
    test(
      'two fresh ${simulated ? 'simulators' : 'peers'} exchange private links, then use the same streams for chat',
      () async {
        final dir = await Directory.systemTemp.createTemp('setup-');
        addTearDown(() => dir.delete(recursive: true));
        Future<({ProcessCore core, Future<Fields> Function(Fields) ask})> open(
          String name,
        ) async {
          final core = await ProcessCore.start(
            executable!,
            stateFile: simulated ? null : '${dir.path}/$name',
            pairing: true,
            otherSimulator: simulated && name == 'bob',
          );
          addTearDown(core.close);
          final port = core.setup!;
          final lines = StreamIterator(port.replies);
          addTearDown(lines.cancel);
          var seq = 0;
          Future<Fields> ask(Fields args) async {
            port.send({...args, 'seq': ++seq});
            expect(await lines.moveNext(), isTrue);
            expect(lines.current['seq'], seq);
            expect(lines.current['error'], isNull);
            return lines.current;
          }

          return (core: core, ask: ask);
        }

        final a = await open('alice');
        final b = await open('bob');
        final alice = await a.ask({'op': 'snapshot'});
        final bob = await b.ask({'op': 'snapshot'});
        var addressA = '127.0.0.1:48103';
        var addressB = '127.0.0.1:48104';
        if (simulated) {
          expect(
            alice['setup'],
            containsPair('endpoint', ReferenceSetup.local),
          );
          expect(bob['setup'], containsPair('endpoint', ReferenceSetup.sender));
        } else {
          final socketA = await RawDatagramSocket.bind(
            InternetAddress.loopbackIPv4,
            0,
          );
          final socketB = await RawDatagramSocket.bind(
            InternetAddress.loopbackIPv4,
            0,
          );
          addressA = '127.0.0.1:${socketA.port}';
          addressB = '127.0.0.1:${socketB.port}';
          socketA.close();
          socketB.close();
        }
        Future<void> invite(
          Future<Fields> Function(Fields) create,
          Future<Fields> Function(Fields) receive,
          Fields sender,
          String bind,
          Fields? policy,
        ) async {
          final created = await create({
            'op': 'invite_create',
            'policy': policy,
          });
          if (created['invite_created'] case {'link': String link}) {
            final review = await receive({
              'op': 'invite_inspect',
              'link': link,
            });
            if ((review['setup'], sender['setup']) case (
              {'reviewed': String hash},
              {'endpoint': String id},
            )) {
              final accepted = await receive({
                'op': 'invite_accept',
                'link_hash': hash,
                'bind': bind,
                'trusted_origin': null,
                'expected_sender': id,
              });
              expect(accepted['setup'], containsPair('state', 'accepted'));
              final fresh = await receive({'op': 'snapshot'});
              expect(fresh.containsKey('invite_created'), isFalse);
              expect(fresh['remote_endpoint'], id);
              expect(fresh['file_peer'], id);
              return;
            }
          }
          fail('No valid invitation or review');
        }

        await invite(a.ask, b.ask, alice, addressB, {
          'addresses': [addressA],
        });
        await invite(b.ask, a.ask, bob, addressA, null);
        a.core.setup!.enterChat();
        b.core.setup!.enterChat();
        // The two offline simulations have separate histories.
        final arrived = (simulated ? a : b).core.snapshots.firstWhere(
          (s) => s.rows.any((r) => r.text == 'hello'),
        );
        a.core.send(Command.submit(chat: '#dev', id: 'one', text: 'hello'), 1);
        final received = await arrived;
        expect(received.rows.single.outgoing, simulated);
        expect(received.toJson().toString(), isNot(contains('lalia:invite/')));
      },
      skip: executable == null ? '$variable not set' : null,
    );
  }
}
