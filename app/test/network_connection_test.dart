import 'dart:convert';
import 'dart:io';

import 'package:flutter_test/flutter_test.dart';
import 'package:hegeltest_flutter/hegeltest_flutter.dart';
import 'package:lalia/core/network_connection.dart';
import 'package:lalia/core/network_pairing.dart';
import 'package:lalia/core/network_pairing_io.dart';

import 'support/hegel.dart';
import 'support/recovery_review.dart';

void main() {
  test('Lalia snapshots require a member choice and forbid a URL', () {
    for (final policy in [
      {'mode': 'lalia'},
      {'mode': 'lalia', 'members': 'false'},
      {'mode': 'lalia', 'url': 'https://relay.example.org/'},
      {'mode': 'lalia', 'members': true, 'url': 'https://relay.example.org/'},
    ]) {
      expect(
        () => ConnectionSettings.fromJson({
          'bind': '127.0.0.1:4567',
          'revision': reviewedTip,
          'managed': false,
          'custom_ca': false,
          'connection': policy,
        }),
        throwsFormatException,
      );
    }
  });

  property(
    'a relay save needs confirmation of the reviewed bind and exact policy',
    (tc) async {
      final port = tc.draw(integers(min: 1, max: 65535));
      final revision = port.toRadixString(16).padLeft(64, '0');
      final url = 'https://relay.example.org:$port';
      final only = tc.draw(booleans());
      final mode = only ? ConnectionMode.relayOnly : ConnectionMode.automatic;
      final members = tc.draw(booleans());
      final before = {
        'bind': '127.0.0.1:$port',
        'revision': revision,
        'managed': false,
        'custom_ca': false,
        'connection': {'mode': 'lalia', 'members': !members},
      };
      final current = ConnectionSettings.fromJson(before);
      final policy = {
        'mode': only ? 'relay-only' : 'automatic',
        'url': tc.draw(booleans()) ? '$url/' : url,
        'members': members,
      };
      final after = {...before, 'revision': reviewedTip, 'connection': policy};
      final temp = await Directory.systemTemp.createTemp('lalia-connection-');
      try {
        final stub = File('${temp.path}/peer');
        final reply = File('${stub.path}.reply');
        await stub.writeAsString(r'''#!/bin/sh
set -eu
printf '%s\n' "$@" > "$0.args"
cat "$0.reply"
''');
        expect((await Process.run('chmod', ['700', stub.path])).exitCode, 0);
        final peer = PeerPairing(stub.path, 'test', PairProfile.installed);
        Future<ConnectionSettings> save(Map<String, Object> snapshot) async {
          await reply.writeAsString(jsonEncode(snapshot));
          return peer.setConnection(current, mode, url, members: members);
        }

        final saved = await save(after);
        expect(await File('${stub.path}.args').readAsLines(), [
          'test',
          'network',
          'set-connection',
          revision,
          policy['mode'],
          url,
          members ? '--members' : '--no-members',
        ]);
        expect(saved.revision, reviewedTip);
        expect(saved.url, policy['url']);
        expect(saved.members, members);

        // Older custom relay snapshots omit the flag, which means on.
        final legacy = {
          ...after,
          'connection': {...policy}..remove('members'),
        };
        expect(ConnectionSettings.fromJson(legacy).members, isTrue);

        // Each reply is well-formed in isolation, including the old snapshot.
        for (final wrong in [
          before,
          if (!members) legacy,
          {...after, 'bind': '[::1]:$port'},
          {...after, 'managed': true},
          for (final change in [
            {'mode': only ? 'automatic' : 'relay-only'},
            {'url': 'https://other.example.org:$port'},
            {'members': !members},
          ])
            {
              ...after,
              'connection': {...policy, ...change},
            },
        ]) {
          ConnectionSettings.fromJson(wrong);
          await expectLater(
            save(wrong),
            throwsFormatException,
            reason: '$wrong',
          );
        }
      } finally {
        await temp.delete(recursive: true);
      }
    },
    testCases: 20,
    skip: !Platform.isLinux,
  );

  test(
    'Lalia saves send only the revision, mode and explicit member flag',
    () async {
      final temp = await Directory.systemTemp.createTemp('lalia-connection-');
      addTearDown(() => temp.delete(recursive: true));
      final stub = File('${temp.path}/peer');
      await stub.writeAsString('''#!/bin/sh
set -eu
case "\$*" in
  "test network connection") members=true ;;
  "test network set-connection $reviewedTip lalia --no-members") members=false ;;
  "test network set-connection $reviewedTip lalia --members") members=true ;;
  *) exit 1 ;;
esac
echo '{"bind":"127.0.0.1:4567","revision":"$reviewedTip","managed":false,
"custom_ca":false,"connection":{"mode":"lalia","members":'\$members'}}'
''');
      expect((await Process.run('chmod', ['700', stub.path])).exitCode, 0);
      final peer = PeerPairing(stub.path, 'test', PairProfile.installed);
      var settings = await peer.connection();
      expect(settings.mode, ConnectionMode.lalia);
      expect(settings.members, isTrue);
      for (final enabled in [false, true]) {
        settings = await peer.setConnection(
          settings,
          ConnectionMode.lalia,
          null,
          members: enabled,
        );
        expect(settings.members, enabled);
        expect(settings.url, isNull);
      }
      await expectLater(
        peer.setConnection(
          settings,
          ConnectionMode.lalia,
          'https://relay.example.org/',
          members: true,
        ),
        throwsFormatException,
      );
    },
    skip: !Platform.isLinux,
  );
}
