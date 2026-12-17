// The built desktop app on a real peer, talking to a second real peer
// that the test plays by hand.  Run with tool/linux-test from the
// repository's development shell.

import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:integration_test/integration_test.dart';
import 'package:lalia/core/process_core.dart';
import 'package:lalia/main.dart';
import 'package:lalia/ui/app.dart';
import 'package:lalia/ui/ident.dart';
import 'package:lalia/ui/store.dart';

import '../test/support/app.dart';
import '../test/support/until.dart';

/// The peer executable bundled beside the app.
final String executable =
    '${File(Platform.resolvedExecutable).parent.path}'
    '${Platform.pathSeparator}lalia-peer';

/// A message as the other person's peer holds it.
typedef Held = ({String id, String author, String? reply});

/// The other person: a peer process the test speaks to directly, in the
/// JSON lines of doc/contract.md.
class Peer {
  Peer._(this._process)
    : _lines = StreamIterator(
        _process.stdout.transform(utf8.decoder).transform(const LineSplitter()),
      );

  static Future<Peer> start(String profile) async {
    final process = await Process.start(executable, [profile]);
    process.stderr.listen(stderr.add);
    final peer = Peer._(process);
    // Whatever the test does, this peer is asked to stop and has
    // stopped before the test ends.
    addTearDown(peer.stop);
    return peer;
  }

  final Process _process;
  final StreamIterator<String> _lines;

  void _send(Map<String, Object?> command) =>
      _process.stdin.writeln(jsonEncode(command));

  void submit(String id, String text) =>
      _send({'op': 'submit', 'chat': '#dev', 'id': id, 'text': text});

  /// The message reading [text], once this peer holds it.
  Future<Held> holds(String text) async {
    // Whatever it already holds, it says again.
    _send({'op': 'snapshot'});
    while (await _lines.moveNext()) {
      final Object? snapshot = jsonDecode(_lines.current);
      if (snapshot case {'error': null, 'rows': final List<Object?> rows}) {
        for (final row in rows) {
          if (row case {
            'chat': '#dev',
            'id': final String id,
            'author': final String author,
            'text': final String said,
            'reply': final String? reply,
          } when said == text) {
            return (id: id, author: author, reply: reply);
          }
        }
      } else {
        fail('The other peer answered ${_lines.current}');
      }
    }
    fail('The other peer stopped before it held "$text".');
  }

  /// Ends the process as closing its terminal would.  Asking again
  /// gives the same answer and touches nothing.
  late final Future<int> _stopped = _process.stdin.close().then(
    (_) => _process.exitCode,
  );
  Future<int> stop() => _stopped;
}

/// Creates the profile in [dir] and returns its public endpoint ID,
/// which an unpaired peer prints before it exits.
Future<String> identity(String dir) async {
  final result = await Process.run(executable, [dir]);
  expect(result.exitCode, 0, reason: '${result.stderr}');
  final id = RegExp(r'Endpoint ID: (\S+)').firstMatch('${result.stderr}');
  expect(id, isNotNull, reason: '${result.stderr}');
  return id!.group(1)!;
}

/// Two different UDP ports on this machine that nothing is using:
/// both are held at once, so they cannot be the same one.
Future<List<int>> freePorts() async {
  final sockets = [
    for (var i = 0; i < 2; i++)
      await RawDatagramSocket.bind(InternetAddress.loopbackIPv4, 0),
  ];
  final ports = [for (final s in sockets) s.port];
  for (final s in sockets) {
    s.close();
  }
  return ports;
}

/// Draws frames until the window shows [finder].  Fails once the
/// window's own core has stopped, since nothing more can change then.
Future<void> shown(WidgetTester tester, Store store, Finder finder) async {
  while (finder.evaluate().isEmpty) {
    if (store.state.coreStopped != null) {
      fail('The core stopped (${store.state.coreStopped}) before $finder.');
    }
    await tester.pump();
  }
}

/// The message line reading [text].
Finder line(String text) => find.ancestor(
  of: find.text(text),
  matching: find.bySemanticsIdentifier(RegExp('^msg:')),
);

/// [label] as the delivery state of the message reading [text].
Finder delivery(String text, String label) => find.descendant(
  of: line(text),
  matching: find.descendant(
    of: find.bySemanticsIdentifier(RegExp('^delivery:')),
    matching: find.text(label),
  ),
);

Future<void> type(WidgetTester tester, String text) async {
  await tester.enterText(composer('#dev'), text);
  await tester.sendKeyEvent(LogicalKeyboardKey.enter);
}

void main() {
  IntegrationTestWidgetsFlutterBinding.ensureInitialized();

  // The peer with the lower endpoint ID is the one that connects, so
  // the window is tried in both places.
  for (final dials in [true, false]) {
    final role = dials ? 'calls' : 'is called by';
    testWidgets(
      'a window that $role a real peer talks with it',
      (tester) async {
        final root = await Directory.systemTemp.createTemp('lalia-window');
        addTearDown(() => root.delete(recursive: true));
        final dirs = ['${root.path}/a', '${root.path}/b'];
        final ids = [await identity(dirs[0]), await identity(dirs[1])];
        final lower = ids[0].compareTo(ids[1]) < 0 ? 0 : 1;
        final mine = dials ? lower : 1 - lower;
        final theirs = 1 - mine;
        final ports = await freePorts();
        for (final i in [0, 1]) {
          await File('${dirs[i]}/peer.json').writeAsString(
            jsonEncode({
              'bind': '127.0.0.1:${ports[i]}',
              'remote': ids[1 - i],
              'address': '127.0.0.1:${ports[1 - i]}',
            }),
          );
        }

        var other = await Peer.start(dirs[theirs]);
        final core = await ProcessCore.start(executable, stateFile: dirs[mine]);
        addTearDown(core.close);
        final store = Store(core, clientId: newClientId());
        await tester.pumpWidget(LaliaApp(store: store));

        // Not a simulation: one channel, nothing claimed in the title
        // bar, and no controls that stand in for the network.
        await shown(tester, store, byId('chat:#dev'));
        await tester.pumpAndSettle();
        expect(textIn('status', ''), findsOneWidget);
        expect(find.textContaining('Simulation'), findsNothing);
        expect(
          exposedIds(tester).where((id) => id.startsWith(RegExp('chat:|sim:'))),
          ['chat:#dev'],
        );

        // What is typed here reaches the other person, and the window
        // learns that it did.
        await type(tester, 'hello from the window');
        final hello = await other.holds('hello from the window');
        expect(hello.author, ids[mine]);
        expect(hello.id, startsWith('${ids[mine]}:'));
        expect(hello.reply, isNull);
        await shown(
          tester,
          store,
          delivery('hello from the window', 'Sent to a peer'),
        );
        expect(textIn('presence', 'Chat online'), findsOneWidget);

        // What the other person says appears under their endpoint ID,
        // with no delivery state of its own.
        other.submit('p1', 'hello from the peer');
        final theirs1 = '${ids[theirs]}:p1';
        final theirLine = ident('msg', '#dev', theirs1);
        await shown(tester, store, byId(theirLine));
        expect(textIn(theirLine, 'hello from the peer'), findsOneWidget);
        expect(textIn(theirLine, ids[theirs].substring(0, 8)), findsOneWidget);
        expect(find.byTooltip(ids[theirs]), findsOneWidget);
        expect(find.text('will'), findsNothing);
        expect(find.text('You'), findsWidgets);
        expect(
          find.descendant(
            of: byId(theirLine),
            matching: find.bySemanticsIdentifier(RegExp('^delivery:')),
          ),
          findsNothing,
        );

        // React from the menu, wait for the other peer to acknowledge
        // it, then remove it from the chip.
        final actions = byId(ident('actions', '#dev', theirs1));
        final thumb = byId(ident('reaction', '#dev', theirs1, '👍'));
        await tester.tap(actions);
        await tester.pumpAndSettle();
        await tester.tap(find.byTooltip('React 👍'));
        await shown(tester, store, thumb);
        await until(
          store,
          (s) => s.row('#dev', theirs1)?.reactions['👍']?.pending == false,
        );
        await tester.pumpAndSettle();
        expect(find.text('Reaction pending'), findsNothing);
        await tester.tap(thumb);
        await until(store, (s) => s.row('#dev', theirs1)!.reactions.isEmpty);
        await tester.pumpAndSettle();
        expect(thumb, findsNothing);

        // A reply made from that message's menu names it to its author
        // by the author's own ID for it.
        expect(byId('quote:#dev'), findsNothing);
        await tester.tap(actions);
        await tester.pumpAndSettle();
        await tester.tap(find.text('Reply in #dev'));
        await tester.pumpAndSettle();
        expect(byId('quote:#dev'), findsOneWidget);
        await type(tester, 'hello back');
        final back = await other.holds('hello back');
        expect(back.author, ids[mine]);
        expect(back.reply, 'p1');
        await shown(tester, store, delivery('hello back', 'Sent to a peer'));

        // The other person goes away.  The window says so, and what is
        // typed meanwhile waits.
        expect(await other.stop(), 0);
        await shown(tester, store, textIn('presence', 'Chat offline'));
        await type(tester, 'are you there');
        await shown(tester, store, line('are you there'));
        await tester.pumpAndSettle();
        expect(textIn('presence', 'Chat offline'), findsOneWidget);
        expect(
          delivery('are you there', 'Queued on this device'),
          findsOneWidget,
        );
        expect(delivery('hello back', 'Sent to a peer'), findsOneWidget);

        // They come back, and it is delivered.
        other = await Peer.start(dirs[theirs]);
        final waited = await other.holds('are you there');
        expect(waited.author, ids[mine]);
        expect(waited.reply, isNull);
        await shown(tester, store, delivery('are you there', 'Sent to a peer'));
        expect(textIn('presence', 'Chat online'), findsOneWidget);
        expect(textIn('status', ''), findsOneWidget);

        expect(await other.stop(), 0);
        expect(await core.close(), 0);
        await tester.pumpAndSettle();
        expect(find.textContaining('Stopped: '), findsOneWidget);
        store.dispose();
        // A watchdog only: every wait above ends when what it waits for
        // happens, and this turns a peer that never delivers into a failure.
      },
      timeout: const Timeout(Duration(minutes: 3)),
    );
  }
}
