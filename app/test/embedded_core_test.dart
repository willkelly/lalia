import 'dart:async';
import 'dart:convert';
import 'dart:io';
import 'dart:typed_data';

import 'package:flutter_test/flutter_test.dart';
import 'package:hegeltest_flutter/hegeltest_flutter.dart';
import 'package:lalia/core/core.dart';
import 'package:lalia/core/embedded_core.dart';
import 'package:lalia/core/embedded_session.dart';
import 'package:lalia/core/protocol.dart';

import 'support/hegel.dart';
import 'support/reference_setup.dart';
import 'support/rust_trace.dart';

void main() {
  final library = embeddedLibrary;
  final skip = library == null ? 'LALIA_EMBEDDED_SIM is not set' : null;

  test('raw bytes survive the boundary without UTF-8 repair', () async {
    final trace = await RustTrace.start(childExecutable!);
    try {
      final bad = Uint8List.fromList([
        ...utf8.encode('{"op":"snapshot","ignored":"'),
        0xff,
        ...utf8.encode('"}'),
      ]);
      final error = await trace.sendBytes(
        bad,
        'invalid UTF-8 in a JSON string',
      );
      expect(Snapshot.decode(error).error, isNotNull);
      final long = jsonEncode({'op': 'snapshot', 'ignored': '二' * 400000});
      expect(
        Snapshot.decode(await trace.send(long, 'over 1 MiB')).error,
        isNull,
      );
    } finally {
      await trace.close();
    }
  }, skip: skip);

  property(
    'independent journals agree across a generated restart',
    (tc) async {
      final dir = await Directory.systemTemp.createTemp('journal-');
      final saved = <String>[];
      try {
        for (var run = 0; run < 2; run++) {
          final trace = await RustTrace.start(childExecutable!, state: dir);
          try {
            final full = await trace.send('{"op":"snapshot"}', 'open $run');
            expect(Snapshot.decode(full).rows.map((r) => r.text), saved);
            final count = tc.draw(integers(min: 1, max: 8));
            for (var i = 0; i < count; i++) {
              final text = tc.draw(sampled(const ['one', 'two\n二', '🎉', 'ث']));
              final command = Command.submit(
                chat: '#dev',
                id: '$run-$i',
                text: text,
              );
              final reply = await trace.send(
                command.encode(i),
                'run $run row $i',
              );
              expect(Snapshot.decode(reply).error, isNull);
              saved.add(text);
              if (tc.draw(booleans())) {
                await trace.send('{"op":"snapshot","limit":1}', 'subscribe');
              }
            }
            await trace.send('{"op":"online","value":true}', 'in flight');
          } finally {
            await trace.close();
          }
        }
      } finally {
        await dir.delete(recursive: true);
      }
    },
    testCases: 30,
    skip: skip,
  );

  test('a paused reader can receive the last reply after close', () async {
    final session = EmbeddedSession.open(library!);
    final replies = <int?>[];
    final reader = session.records.listen((line) {
      replies.add(Snapshot.decode(utf8.decode(line)).seq);
    })..pause();
    final delivered = reader.asFuture<void>();
    expect(session.send('{"op":"snapshot","seq":1}'), isTrue);
    await session.close();
    expect(replies, isEmpty);
    reader.resume();
    await delivered;
    expect(replies, [1]);
  }, skip: skip);

  test('normal close drains accepted commands through paused output', () async {
    final session = EmbeddedSession.open(library!);
    final records = StreamIterator(session.records);
    for (var i = 0; i < 256; i++) {
      expect(session.send('{"op":"snapshot","seq":$i}'), isTrue);
    }
    final closed = session.close();
    expect(session.send('{}'), isFalse);
    for (var i = 0; i < 256; i++) {
      expect(await records.moveNext(), isTrue);
      expect(records.current.last, 10);
      expect(Snapshot.decode(utf8.decode(records.current)).seq, i);
    }
    expect(await records.moveNext(), isFalse);
    await closed;
    await session.close();
  }, skip: skip);

  test(
    'cancel setup wakes a paused port and discards pending output',
    () async {
      final session = EmbeddedSession.open(library!, pairing: true);
      final done = Completer<void>();
      final reader = session.records.listen(
        (_) => fail('late setup reply'),
        onDone: done.complete,
      )..pause();
      for (var i = 0; i < 16; i++) {
        expect(session.send('{"op":"snapshot","seq":$i}'), isTrue);
      }
      await session.stop();
      await session.stop();
      reader.resume();
      await done.future;
    },
    skip: skip,
  );

  test(
    'one visible stop on byte budget exhaustion or invalid framing',
    () async {
      for (final invalid in [false, true]) {
        final session = EmbeddedSession.open(library!);
        final stopped = expectLater(
          session.records,
          emitsInOrder([emitsError(isA<CoreFailure>()), emitsDone]),
        );
        // No input credit can arrive in this Dart turn. These commands
        // occupy 9 MiB of UTF-8, despite only 3 Mi code units.
        if (invalid) {
          expect(session.send('{}\n{}'), isFalse);
        } else {
          final text = '二' * (512 * 1024);
          final accepted = List.generate(6, (_) => session.send(text));
          expect(accepted.first, isTrue);
          expect(accepted.last, isFalse);
        }
        expect(session.send('{}'), isFalse);
        await stopped;
        await session.close();
      }
    },
    skip: skip,
  );

  test('setup prefix switches to chat on the same worker', () async {
    final core = EmbeddedCore(library!, pairing: true);
    final setup = core.setup!;
    final replies = StreamIterator(setup.replies);
    final chat = core.snapshots.toList();
    setup.send({'op': 'invite_inspect', 'seq': 1, 'link': ReferenceSetup.demo});
    expect(await replies.moveNext(), isTrue);
    setup.send({
      'op': 'invite_accept',
      'seq': 2,
      'link_hash': ReferenceSetup.links[ReferenceSetup.demo],
      'expected_sender': ReferenceSetup.sender,
      'trusted_origin': null,
      'bind': ReferenceSetup.bind,
    });
    expect(await replies.moveNext(), isTrue);
    expect(replies.current['setup'], containsPair('state', 'accepted'));
    setup.enterChat();
    expect(await replies.moveNext(), isFalse);
    setup.send({'op': 'snapshot', 'seq': 99});
    core.send(const Command.snapshot(), 3);
    await core.close();
    final snapshot = (await chat).single;
    expect(snapshot.remoteEndpoint, ReferenceSetup.sender);
    expect(snapshot.seq, 3);
  }, skip: skip);

  test('state is exclusive and reopens immediately after close', () async {
    final dir = await Directory.systemTemp.createTemp('embedded-');
    addTearDown(() => dir.delete(recursive: true));
    EmbeddedCore open() =>
        EmbeddedCore(library!, stateFile: '${dir.path}/state');
    final first = open();
    final sent = first.snapshots.first;
    first.send(Command.submit(chat: '#dev', id: 'm', text: 'saved'), 1);
    expect((await sent).error, isNull);
    final busy = open();
    await expectLater(
      busy.snapshots,
      emitsInOrder([emitsError(isA<CoreFailure>()), emitsDone]),
    );
    await busy.close();
    await first.close();
    final reopened = open();
    final replies = reopened.snapshots.toList();
    reopened.send(const Command.snapshot(), 2);
    await reopened.close();
    expect((await replies).single.rows.single.text, 'saved');
  }, skip: skip);
}
