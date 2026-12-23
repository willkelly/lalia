import 'dart:convert';
import 'dart:io';

import 'package:flutter_test/flutter_test.dart';
import 'package:hegeltest_flutter/hegeltest_flutter.dart';
import 'package:lalia/core/core.dart';
import 'package:lalia/core/network_pairing.dart';
import 'package:lalia/core/network_pairing_io.dart';
import 'package:lalia/core/network_signup.dart';
import 'package:lalia/core/network_signup_io.dart';

import 'support/hegel.dart';

// Public test vector from doc/recovery.md.
const _code =
    '000G-40R4-0M30-E209-185G-R38E-1W81-24GK-2GAH-C5RR-34D1-P70X-3RFH-QGRK';
final _settings = {
  'LALIA_RECOVERY_ORIGIN': 'https://auth.wilk.dev',
  'LALIA_RECOVERY_SERVICE': 'ab' * 32,
};

void main() {
  property(
    'only the exact invitation origin and canonical token are accepted',
    (tc) {
      final bytes = tc.draw(
        lists(integers(min: 0, max: 255), minSize: 32, maxSize: 32),
      );
      final token = base64Url.encode(bytes).replaceAll('=', '');
      final address = 'https://auth.wilk.dev/invite#$token';
      expect(InvitationLink(address).address, address);
      final uri = Uri.parse(address);
      expect(uri.removeFragment().toString(), 'https://auth.wilk.dev/invite');
      expect(uri.fragment, token);
      for (final bad in [
        'https://auth.wilk.dev/invite/$token',
        'https://auth.wilk.dev/invite?$token',
        address.replaceFirst('https:', 'http:'),
        address.replaceFirst('dev/', 'dev.example/'),
        address.replaceFirst('dev/', 'dev@other.example/'),
        '$address#secret',
        '$address?join=1',
        '$address=',
        '${address.substring(0, address.length - 1)}B',
      ]) {
        expect(() => InvitationLink(bad), throwsFormatException);
      }
    },
  );

  test('all four fixed-width pin fields are required before drafting', () {
    final pin = {
      for (final field in [
        'network',
        'genesis',
        'initial_key',
        'safe_conversation',
      ])
        field: List.filled(32, 1),
    };
    expect(SignupPin(jsonEncode(pin)).json, jsonEncode(pin));
    for (final key in pin.keys) {
      for (final bad in [null, List.filled(31, 0), List.filled(32, -1)]) {
        expect(
          () => SignupPin(jsonEncode({...pin, key: bad})),
          throwsFormatException,
        );
      }
    }
  });

  test(
    'interrupted enrollment takes precedence over visible signup files',
    () async {
      final dir = await Directory.systemTemp.createTemp('lalia-enrollment-');
      addTearDown(() => dir.delete(recursive: true));
      final marker = await File('${dir.path}/network.enrollment').create();
      final blocked = throwsA(isA<EnrollmentConfigurationFailure>());
      for (final file in [null, 'network.request', 'network.json']) {
        if (file != null) await File('${dir.path}/$file').writeAsString('{}');
        for (final env in [
          <String, String>{},
          {'LALIA_RECOVERY_SERVICE': 'ab' * 32},
          {..._settings, 'LALIA_RECOVERY_ORIGIN': 'https://other.invalid'},
        ]) {
          final peer = PeerSignup('/unused', dir.path, environment: env);
          expect(peer.canRegister, isFalse);
          await expectLater(pairProfile(dir.path, environment: env), blocked);
          await expectLater(peer.status(), blocked);
          await expectLater(
            peer.register(
              (_) async => fail('browser'),
              RecoveryCode.parse(_code)!,
            ),
            blocked,
          );
        }
        expect(
          await pairProfile(dir.path, environment: _settings),
          PairProfile.enrolling,
        );
      }
      await marker.delete();
      expect(await pairProfile(dir.path), PairProfile.installed);
    },
  );

  test(
    'signed enrollment retries only local publication with private stdin and files',
    () async {
      final base = await Directory.systemTemp.createTemp('signup test ');
      addTearDown(() => base.delete(recursive: true));
      final profile = await Directory('${base.path}/profile').create();
      await File('${profile.path}/network.enrollment').create();
      final failOnce = await File('${profile.path}/fail').create();
      final binary = File('${base.path}/lalia-peer');
      await binary.writeAsString(
        r'''#!/bin/sh
set -eu
test "$2" = network
case "$3" in
  enrollment-state)
    test "$#" = 3
    echo null ;;
  finish-enrollment)
    test "$#" = 5
    test "$4" = SERVICE_KEY
    test "$(cat "$5")" = null
    test "$(stat -c %a "$5")" = 600
    test "$(stat -c %a "$(dirname "$5")")" = 700
    dirname "$5" >> "$1/temps"
    read -r code
    test "$code" = TEST_VECTOR
    if test -f "$1/fail"; then
      echo "$code" >&2
      exit 1
    fi
    touch "$1/network.request"
    rm "$1/network.enrollment" ;;
  *) exit 2 ;;
esac
'''
            .replaceAll('TEST_VECTOR', _code)
            .replaceAll('SERVICE_KEY', _settings['LALIA_RECOVERY_SERVICE']!),
      );
      expect((await Process.run('chmod', ['700', binary.path])).exitCode, 0);
      final peer = PeerSignup(
        binary.path,
        profile.path,
        environment: _settings,
      );
      Future<void> resume() => peer.register(
        (_) async => fail('unexpected browser'),
        RecoveryCode.parse(_code)!,
      );
      await expectLater(
        resume(),
        throwsA(
          isA<CoreFailure>().having(
            (e) => e.reason,
            'error',
            isNot(contains(_code)),
          ),
        ),
      );
      expect(await peer.status(), SignupProfile.enrolling);
      await failOnce.delete();
      await resume();
      expect(await peer.status(), SignupProfile.requested);
      final paths = await File('${profile.path}/temps').readAsLines();
      expect(paths, hasLength(2));
      for (final path in paths) {
        expect(await Directory(path).exists(), isFalse);
      }
    },
  );
}
