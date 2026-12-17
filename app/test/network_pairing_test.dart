import 'dart:convert';
import 'dart:io';

import 'package:flutter_test/flutter_test.dart';
import 'package:lalia/core/core.dart';
import 'package:lalia/core/network_connection.dart';
import 'package:lalia/core/network_pairing.dart';
import 'package:lalia/core/open_io.dart';
import 'package:lalia/core/protocol.dart';
import 'package:lalia/core/setup.dart';

import 'support/recovery_review.dart';

Future<NetworkPairing> _start(String program, String path) async =>
    (await openPairing(
      environment: {'LALIA_PAIR_PROFILE': path, 'LALIA_PEER': program},
    ))!;

Future<Snapshot> _open(NetworkPairing pairing) async {
  final core = await pairing.openChat();
  try {
    expect(
      core,
      isA<LocalCore>().having((c) => c.stateFile, 'profile', pairing.profile),
    );
    final reply = core.snapshots.firstWhere((s) => s.seq == 1);
    core.send(const Command.snapshot(), 1);
    return await reply;
  } finally {
    await core.close();
  }
}

void main() {
  test('legacy relay settings default on but respect an explicit off', () {
    for (final mode in ['automatic', 'relay-only']) {
      ConnectionSettings read(bool? members) => ConnectionSettings.fromJson({
        'bind': '127.0.0.1:4567',
        'revision': reviewedTip,
        'managed': false,
        'custom_ca': false,
        'connection': {
          'mode': mode,
          'url': 'https://relay.example.org/',
          'members': ?members,
        },
      });
      expect(read(null).members, isTrue);
      expect(read(false).members, isFalse);
      expect(read(true).members, isTrue);
    }
  });

  test(
    'an earlier SQLite trial gives registration guidance on startup',
    () async {
      final root = await Directory.systemTemp.createTemp('lalia-earlier-');
      addTearDown(() => root.delete(recursive: true));
      final peer = File('${root.path}/runner');
      await peer.writeAsString('#!/bin/sh\nread -r request\nexit 5\n');
      expect((await Process.run('chmod', ['700', peer.path])).exitCode, 0);
      await File('${root.path}/network.json').create();
      await expectLater(
        _open(await _start(peer.path, root.path)),
        throwsA(isA<EarlierTrial>()),
      );
    },
  );

  test('device review requires a unique local endpoint and device IDs', () {
    final here = {
      'endpoint': '11' * 32,
      'device': '22' * 32,
      'revocable': false,
    };
    final other = {
      'endpoint': '33' * 32,
      'device': '44' * 32,
      'revocable': true,
    };
    for (final rows in [
      [other],
      [
        here,
        {...other, 'endpoint': here['endpoint']},
      ],
      [
        here,
        {...other, 'device': here['device']},
      ],
      [
        here,
        {...other, 'device': '1122'},
      ],
      [
        here,
        {...other, 'signup': 'false'},
      ],
      [
        {...here, 'revocable': true},
        other,
      ],
    ]) {
      expect(
        () => DeviceReview.fromJson({
          'tip': '55' * 32,
          'local': here['endpoint'],
          'can_revoke': true,
          'devices': rows,
        }),
        throwsFormatException,
      );
    }
  });

  test(
    'review rejects incomplete identities and ambiguous retirement choices',
    () {
      final offer = PairMessage('{"offer":true}');
      final device = {'endpoint': keptEndpoint, 'eligible': true};
      for (final malformed in [
        {'tip': 'abcd'},
        {'account_fingerprint': comparison},
        {'account_fingerprint': '$fingerprint\nmalformed'},
        {'account_fingerprint': null},
        {'comparison': '0246 8ace 1357 9bdf'},
        {
          'pin': {'network': 'aa' * 32},
        },
        {'retire_by_default': false},
        {
          'helper': {'endpoint': helperEndpoint, 'address': 'host:123'},
        },
        {'devices': []},
        {
          'devices': [
            device,
            {...device, 'eligible': false},
          ],
        },
        {
          'devices': [
            {'endpoint': keptEndpoint},
          ],
        },
        {
          'devices': [
            {...device, 'endpoint': 'invalid'},
          ],
        },
      ]) {
        expect(
          () => RecoveryReview.parse(
            offer,
            jsonEncode({...recoveryReview(), ...malformed}),
          ),
          throwsFormatException,
        );
      }
    },
  );

  test(
    'explicit profiles and simulator launches bypass the default network',
    () async {
      for (final key in [
        'LALIA_PROFILE',
        'LALIA_PAIR_PROFILE',
        'LALIA_CORE',
        'LALIA_SIMULATE_SETUP',
        'LALIA_STATE',
        'LALIA_EMBEDDED_SIM',
      ]) {
        expect(await openDefaultNetwork(environment: {key: '1'}), isNull);
      }
      expect(
        await openPairing(environment: {'LALIA_PROFILE': 'normal'}),
        isNull,
      );
      for (final env in [
        {'LALIA_PAIR_PROFILE': ''},
        {'LALIA_PAIR_PROFILE': 'new', 'LALIA_PROFILE': 'other'},
        {'LALIA_PAIR_PROFILE': 'new', 'LALIA_SIMULATE_SETUP': '2'},
        {
          'LALIA_PAIR_PROFILE': 'new',
          'LALIA_PEER': Platform.resolvedExecutable,
        },
      ]) {
        await expectLater(
          openPairing(environment: env),
          throwsA(isA<CoreFailure>()),
        );
      }
    },
  );

  test(
    'first launch respects XDG, leaves no files and rejects unknown profiles',
    () async {
      final temp = await Directory.systemTemp.createTemp('lalia-first-');
      addTearDown(() => temp.delete(recursive: true));
      final peer = await File('${temp.path}/peer').create();
      Future<NetworkPairing?> launch(String data) => openDefaultNetwork(
        environment: {
          'LALIA_PEER': peer.path,
          'XDG_DATA_HOME': data,
          'HOME': temp.path,
        },
      );
      final fresh = await launch('relative');
      expect(fresh?.profile, '${temp.path}/.local/share/lalia/default');
      expect(fresh?.initial, PairProfile.empty);
      expect(await Directory('${temp.path}/.local').exists(), isFalse);
      final data = '${temp.path}/My Data';
      final path = '$data/lalia/default';
      expect((await launch(data))?.profile, path);
      expect(await Directory(data).exists(), isFalse);
      await Directory(data).create();
      final link = await Link('$data/lalia').create(temp.path);
      await expectLater(launch(data), throwsA(isA<CoreFailure>()));
      await link.delete();
      await Directory(path).create(recursive: true);
      await File('$path/identity').create();
      await expectLater(launch(data), throwsA(isA<CoreFailure>()));
      await File('$path/network.request').create();
      expect((await launch(data))?.initial, PairProfile.requested);
      await File('$path/network.request').delete();
      await File('$path/network.json').create();
      final marker = await File('$path/network.sign-in').create();
      final interrupted = await launch(data);
      expect(interrupted?.initial, PairProfile.signingIn);
      await expectLater(interrupted!.openChat(), throwsA(isA<CoreFailure>()));
      await marker.delete();
      expect((await launch(data))?.initial, PairProfile.installed);
      await File('$path/peer.json').create();
      await expectLater(launch(data), throwsA(isA<CoreFailure>()));
      expect(await File('$path/identity').exists(), isTrue);
    },
    skip: !Platform.isLinux,
  );

  test(
    'only the peer touches profiles; JSON inputs are private and ephemeral even on failure',
    () async {
      final temp = await Directory.systemTemp.createTemp('pair test ');
      addTearDown(() => temp.delete(recursive: true));
      final root = await Directory('${temp.path}/original').create();
      await File('${root.path}/network.json').create();
      final fresh = Directory('${temp.path}/new profile');
      final peer = File('${temp.path}/lalia-peer');
      await peer.writeAsString(r'''#!/bin/sh
set -eu
base=$(dirname "$0")
check_input() {
  test -f "$1"
  stat -c %a "$1" "$(dirname "$1")" >> "$base/modes"
  test "$(cat "$1")" = "$2"
  dirname "$1" >> "$base/temps"
}
if test "$#" = 1; then
  test -f "$1/network.json"
  read -r line
  echo '{"rev":1,"seq":1,"online":false,"chats":[],"rows":[]}'
  exit 0
fi
test "$2" = network
request='{"request":true,"extra":9007199254740995}'
case "$3" in
  revoke-device)
    test "$#" = 5
    test "$1" = "$base/original"
    test "$4" = "$(cat "$base/target")"
    test "$5" = "$(cat "$base/tip")"
    if test -f "$base/stale"; then
      echo 'private diagnostics' >&2
      if test -f "$base/output"; then cat "$base/output"; fi
      exit "$(cat "$base/stale")"
    fi ;;
  recovery-code|check-recovery|unlock-history)
    test "$#" = 3
    test "$1" = "$base/original"
    expected=0000
    for i in 1 2 3 4 5 6 7 8 9 10 11 12 13; do expected="$expected-0000"; done
    if test "$3" = recovery-code; then
      echo "$expected"
      if test -f "$base/extra"; then echo "private diagnostics"; fi
    else
      read -r code
      test "$code" = "$expected"
      if read -r more; then exit 1; fi
      if test -f "$base/extra"; then
        echo "$code" >&2
        exit 1
      fi
    fi ;;
  pair-offer)
    test "$#" = 3
    test "$1" = "$base/original"
    echo '{"offer":true}' ;;
  pair-request)
    test "$#" = 5
    test "$4" = '127.0.0.1:4242'
    check_input "$5" '{"offer":true}'
    mkdir -p "$1"
    touch "$1/network.pair-request"
    echo 'truncated' ;;
  pair-pending)
    test "$#" = 3
    test -f "$1/network.pair-request"
    echo "$request" ;;
  pair-reveal)
    test "$#" = 4
    test "$1" = "$base/original"
    check_input "$4" "$request"
    echo '{"reveal":true}' ;;
  pair-code)
    test "$#" = 4
    test -f "$1/network.pair-request"
    check_input "$4" '{"reveal":true}'
    cat "$base/output" ;;
  pair-approve)
    test "$#" = 4
    test "$1" = "$base/original"
    check_input "$4" "$request"
    read -r code
    if test "$code" != '0123abcd4567'; then
      echo "private diagnostics: $code" >&2
      exit 1
    fi
    echo '{"approval":true}' ;;
  pair-cancel)
    test "$#" = 3
    if test -f "$1/network.json"; then
      touch "$1/cancelled"
    else
      rm "$1/network.pair-request"
    fi ;;
  pair-join)
    test "$#" = 4
    test -f "$1/network.pair-request"
    if test -f "$base/decline"; then
      check_input "$4" '{"wrong":true}'
      echo 'private diagnostics' >&2
      exit 1
    fi
    check_input "$4" '{"approval":true}'
    touch "$1/network.json" ;;
  *) exit 2 ;;
esac
''');
      expect((await Process.run('chmod', ['700', peer.path])).exitCode, 0);
      final original = await _start(peer.path, root.path);
      final device = await _start(peer.path, fresh.path);
      expect(original.initial, PairProfile.installed);
      expect(device.initial, PairProfile.empty);
      expect(await fresh.exists(), isFalse);
      final review = DeviceReview.fromJson({
        'local': keptEndpoint,
        'tip': reviewedTip,
        'can_revoke': true,
        'devices': [
          {'endpoint': keptEndpoint, 'device': '11' * 32, 'revocable': false},
          {'endpoint': lostEndpoint, 'device': '22' * 32, 'revocable': true},
        ],
      });
      await File('${temp.path}/target').writeAsString(lostEndpoint);
      await File('${temp.path}/tip').writeAsString(reviewedTip);
      if (original case NetworkDevices manager) {
        await manager.revokeDevice(review, lostEndpoint);
        final status = await File('${temp.path}/stale').writeAsString('3');
        await expectLater(
          manager.revokeDevice(review, lostEndpoint),
          throwsA(isA<StaleDeviceReview>()),
        );
        await status.writeAsString('4');
        await expectLater(
          manager.revokeDevice(review, lostEndpoint),
          throwsA(isA<ProfileBusy>()),
        );
        await status.writeAsString('1');
        await expectLater(
          manager.revokeDevice(review, lostEndpoint),
          throwsA(isA<CoreFailure>()),
        );
        await status.writeAsString('3');
        await File('${temp.path}/output').writeAsString('unexpected reply');
        await expectLater(
          manager.revokeDevice(review, lostEndpoint),
          throwsA(isA<CoreFailure>()),
        );
        await status.writeAsString('4');
        await expectLater(
          manager.revokeDevice(review, lostEndpoint),
          throwsA(allOf(isA<CoreFailure>(), isNot(isA<ProfileBusy>()))),
        );
      } else {
        fail('Peer must support device review.');
      }
      final recovery = await original.recoveryCode();
      await original.checkRecovery(recovery);
      await original.unlockHistory(recovery);
      final extra = await File('${temp.path}/extra').create();
      await expectLater(original.recoveryCode(), throwsFormatException);
      await expectLater(
        original.checkRecovery(recovery),
        throwsA(
          isA<CoreFailure>().having(
            (e) => e.reason.contains(recovery.printed),
            'exposes the code',
            isFalse,
          ),
        ),
      );
      await extra.delete();
      final offer = await original.offer();
      await expectLater(
        device.request('127.0.0.1:4242', offer),
        throwsFormatException,
      );
      final restarted = await _start(peer.path, fresh.path);
      expect(restarted.initial, PairProfile.pending);
      await expectLater(restarted.openChat(), throwsA(isA<CoreFailure>()));
      final normal = await openCore(
        environment: {'LALIA_PROFILE': fresh.path, 'LALIA_PEER': peer.path},
      );
      expect(
        normal,
        isA<FailedCore>().having(
          (c) => c.reason,
          'reason',
          contains('LALIA_PAIR_PROFILE'),
        ),
      );
      final request = await restarted.pending();
      final reveal = await original.reveal(request);
      final output = File('${temp.path}/output');
      const malformed = [
        '0123abcd4567',
        '\uFEFF0123abcd4567\n',
        '0123ABCD4567\n',
        '0123abcd456g\n',
        '0123abcd4567\n\n',
        '{"code":"0123abcd4567"}\n',
      ];
      for (final value in malformed) {
        await output.writeAsString(value);
        await expectLater(restarted.code(reveal), throwsFormatException);
      }
      await output.writeAsString('0123abcd4567\n');
      final code = await restarted.code(reveal);
      expect(code, '0123abcd4567');
      await expectLater(
        original.approve(request, '111111111111'),
        throwsA(
          isA<CoreFailure>().having(
            (e) => e.reason,
            'error',
            isNot(contains('111111111111')),
          ),
        ),
      );
      await original.cancel();
      await restarted.cancel();
      expect(await File('${root.path}/cancelled').exists(), isTrue);
      expect(
        (await _start(peer.path, root.path)).initial,
        PairProfile.installed,
      );
      expect((await _start(peer.path, fresh.path)).initial, PairProfile.empty);
      await expectLater(restarted.openChat(), throwsA(isA<CoreFailure>()));
      await expectLater(
        restarted.request('127.0.0.1:4242', await original.offer()),
        throwsFormatException,
      );
      final next = await restarted.pending();
      final typed = await restarted.code(await original.reveal(next));
      final approval = await original.approve(next, typed);
      final decline = await File('${temp.path}/decline').create();
      await expectLater(
        restarted.join(PairMessage('{"wrong":true}')),
        throwsA(
          isA<CoreFailure>().having(
            (e) => e.reason,
            'error',
            isNot(contains('private')),
          ),
        ),
      );
      await decline.delete();
      await restarted.join(approval);
      expect(
        (await _start(peer.path, fresh.path)).initial,
        PairProfile.installed,
      );
      expect((await _open(restarted)).seq, 1);
      final paths = await File('${temp.path}/temps').readAsLines();
      expect(await File('${temp.path}/modes').readAsLines(), [
        for (final _ in paths) ...['600', '700'],
      ]);
      expect(paths, hasLength(10 + malformed.length));
      for (final dir in paths) {
        expect(await Directory(dir).exists(), isFalse);
      }
    },
    skip: !Platform.isLinux,
  );

  test(
    'recovery commands bind the review and alerts, keeping codes on stdin',
    () async {
      final temp = await Directory.systemTemp.createTemp('replacement test ');
      addTearDown(() => temp.delete(recursive: true));
      final helperDir = await Directory('${temp.path}/helper').create();
      await File('${helperDir.path}/network.json').create();
      final peer = File('${temp.path}/lalia-peer');
      await File(
        '${temp.path}/review',
      ).writeAsString(jsonEncode(recoveryReview()));
      await File(
        '${temp.path}/reply-review',
      ).writeAsString(jsonEncode(replyReview()));
      await peer.writeAsString(r'''#!/bin/sh
set -eu
base=$(dirname "$0")
test "$2" = network
offer='{"proof":9007199254740995}'
reply='{"signed":true}'
check_input() {
  test "$(stat -c %a "$1")" = 600
  test "$(stat -c %a "$(dirname "$1")")" = 700
  test "$(cat "$1")" = "$2"
  dirname "$1" >> "$base/temps"
}
repeat() { printf '%064d' 0 | tr 0 "$1"; }
expected=0000
for i in 1 2 3 4 5 6 7 8 9 10 11 12 13; do expected="$expected-0000"; done
case "$3" in
  recovery-offer)
    test "$1" = "$base/helper"
    test "$#" = 4
    test "$4" = "$(repeat a)"
    echo "$offer" ;;
  recovery-review)
    test "$#" = 4
    check_input "$4" "$offer"
    cat "$base/review" ;;
  recover)
    test "$1" = "$base/new"
    test "$4" = '[::1]:4433'
    check_input "$5" "$offer"
    test "$6" = "$(repeat e)"
    if test "$#" != 6; then
      test "$#" = 7
      test "$7" = "$(repeat b)"
    fi
    read -r old
    read -r new
    if read -r more; then exit 1; fi
    test "$old" = "$expected"
    test "$new" = "$(echo "$expected" | tr 0 1)"
    if test "$#" = 6; then
      echo "$old $new" >&2
      exit 1
    fi
    echo "$reply" ;;
  review-recovery-reply|accept-recovery)
    test "$1" = "$base/helper"
    test "$#" = 4
    check_input "$4" "$reply"
    if test "$3" = review-recovery-reply; then cat "$base/reply-review"; fi ;;
  replacement-alert)
    test "$#" = 3
    if test -f "$base/alert"; then cat "$base/alert"; else echo null; fi ;;
  replacement-scope)
    test "$#" = 3
    test "$1" = "$base/helper"
    test "$LALIA_RECOVERY_SERVICE" = "$(repeat a)"
    if read -r more; then exit 1; fi
    cat "$base/scope" ;;
  merge-replacement-view)
    test "$#" = 4
    test "$1" = "$base/helper"
    if read -r more; then exit 1; fi
    check_input "$4" '{"pin":{}, "directory":{"private":9007199254740995}}'
    if test -f "$base/decline"; then
      cat "$4" >&2
      exit 1
    fi ;;
  replacement-plan)
    test "$#" = 3
    if read -r more; then exit 1; fi
    cat "$base/plan" ;;
  replacement-package|approval-package|install-replacement-status)
    read -r new
    test "$new" = "$(echo "$expected" | tr 0 1)"
    if read -r more; then exit 1; fi
    if test "$3" = install-replacement-status; then
      test "$#" = 4
      check_input "$4" '{"full": 9007199254740995, "finalized":true}'
      exit 0
    fi
    test "$LALIA_RECOVERY_ORIGIN" = 'https://recovery.invalid'
    test "$LALIA_RECOVERY_SERVICE" = "$(repeat a)"
    test "$4" = 7
    if test "$3" = approval-package; then
      test "$#" = 5
      check_input "$5" '{"full": 9007199254740995, "pending":true}'
      cat "$base/approve"
    else
      test "$#" = 4
      cat "$base/begin"
    fi ;;
  record-replacement-notice)
    test "$#" = 4
    check_input "$4" '{"status":9007199254740995}'
    cat "$base/alert" ;;
  stop-replacement|stop-replacement-code|send-stop-replacement-code)
    test "$#" = 4
    test "$4" = "$(repeat f)"
    if test "$3" != stop-replacement; then
      read -r old
      test "$old" = "$expected"
    fi
    if read -r more; then exit 1; fi
    if test "$3" = send-stop-replacement-code; then
      test "$LALIA_RECOVERY_ORIGIN" = origin
      test "$LALIA_RECOVERY_SERVICE" = service
      cat "$base/alert"
      exit 0
    fi
    echo "$reply" ;;
  *) exit 2 ;;
esac
''');
      expect((await Process.run('chmod', ['700', peer.path])).exitCode, 0);
      final helper = await _start(peer.path, helperDir.path);
      final device = await _start(peer.path, '${temp.path}/new');
      await expectLater(helper.recoveryOffer('bad'), throwsFormatException);
      final offer = await helper.recoveryOffer(lostEndpoint);
      final review = await device.reviewRecovery(offer);
      final old = RecoveryCode.parse('0' * 56)!;
      final fresh = RecoveryCode.parse('1' * 56)!;
      Future<PairMessage> recover(Set<String> keep, RecoveryCode code) =>
          device.recover(
            review: review,
            address: '[::1]:4433',
            survivors: keep,
            previous: old,
            fresh: code,
          );
      await expectLater(recover({keptEndpoint}, old), throwsFormatException);
      await expectLater(
        recover({revokedEndpoint}, fresh),
        throwsFormatException,
      );
      await expectLater(
        recover({}, fresh),
        throwsA(
          isA<CoreFailure>().having(
            (e) =>
                e.reason.contains(old.printed) ||
                e.reason.contains(fresh.printed),
            'exposes private codes',
            isFalse,
          ),
        ),
      );
      final reply = await recover({keptEndpoint}, fresh);
      await helper.acceptRecovery(await helper.reviewRecoveryReply(reply));
      expect(await helper.replacementAlert(), isNull);
      final alert = File('${temp.path}/alert');
      final row = replacementAlertRow('pending');
      for (final bad in [
        {'phase': 'other'},
        {'known_initiator': null},
        {'device': 'short'},
        {'binding': 'F' * 64},
      ]) {
        await alert.writeAsString(jsonEncode({...row, ...bad}));
        await expectLater(helper.replacementAlert(), throwsFormatException);
      }
      await alert.writeAsString(jsonEncode(row));
      final pending = await helper.recordReplacementNotice(
        PairMessage('{"status":9007199254740995}'),
      );
      expect(pending.device, lostEndpoint);
      expect((await helper.stopReplacement(pending)).json, reply.json);
      expect(
        (await helper.stopReplacement(pending, code: old)).json,
        reply.json,
      );
      Future<NetworkPairing> configured(Map<String, String> settings) async =>
          (await openPairing(
            environment: {
              'LALIA_PAIR_PROFILE': helperDir.path,
              'LALIA_PEER': peer.path,
              ...settings,
            },
          ))!;
      const origin = {'LALIA_RECOVERY_ORIGIN': 'origin'};
      const service = {'LALIA_RECOVERY_SERVICE': 'service'};
      expect(helper.canSendStop, isFalse);
      for (final partial in [
        origin,
        service,
        {...origin, 'LALIA_RECOVERY_SERVICE': ' '},
      ]) {
        final local = await configured(partial);
        expect(local.canSendStop, isFalse);
        await expectLater(
          local.sendStopReplacement(pending, old),
          throwsFormatException,
        );
      }
      final direct = await configured({...origin, ...service});
      expect(direct.canSendStop, isTrue);
      expect(direct.recoveryPage, isNull);
      final linked = await configured({
        'LALIA_RECOVERY_ORIGIN': 'https://recovery.invalid',
        'LALIA_RECOVERY_SERVICE': 'a' * 64,
      });
      expect(
        linked.recoveryPage.toString(),
        'https://recovery.invalid/account#recovery',
      );
      final scope = File('${temp.path}/scope');
      final ids = {'network': helperEndpoint, 'account': keptEndpoint};
      for (final bad in [
        {'network': helperEndpoint.toUpperCase()},
        {'account': keptEndpoint.substring(1)},
        {'account': null},
        {'proof': {}},
      ]) {
        await scope.writeAsString(jsonEncode({...ids, ...bad}));
        await expectLater(linked.replacementScope(), throwsFormatException);
      }
      await scope.writeAsString(jsonEncode(ids));
      await expectLater(direct.replacementScope(), throwsFormatException);
      expect(jsonDecode((await linked.replacementScope()).json), ids);
      final directory = PairMessage.replacementView(
        '{"pin":{}, "directory":{"private":9007199254740995}}',
      );
      final decline = await File('${temp.path}/decline').create();
      await expectLater(
        linked.mergeReplacementView(directory),
        throwsA(
          isA<CoreFailure>().having(
            (e) => e.reason,
            'error',
            isNot(contains('private')),
          ),
        ),
      );
      await decline.delete();
      await linked.mergeReplacementView(directory);
      final plan = File('${temp.path}/plan');
      final rowPlan = {'attempt': 7, 'days': 14, 'prepared': true};
      for (final bad in [
        {'attempt': 0},
        {'days': 8},
        {'prepared': 'false'},
      ]) {
        await plan.writeAsString(jsonEncode({...rowPlan, ...bad}));
        await expectLater(linked.replacementPlan(), throwsFormatException);
      }
      await plan.writeAsString(jsonEncode(rowPlan));
      final saved = await linked.replacementPlan();
      expect(saved.prepared, isTrue);
      expect(saved.days, 14);
      expect(saved.attempt, 7);
      final begin = File('${temp.path}/begin');
      await begin.writeAsString(replacementPackageJson('finalize'));
      await expectLater(
        linked.replacementPackage(saved.attempt, fresh),
        throwsFormatException,
      );
      await begin.writeAsString(replacementPackageJson('begin'));
      await File(
        '${temp.path}/approve',
      ).writeAsString(replacementPackageJson('finalize'));
      expect(
        (await linked.replacementPackage(saved.attempt, fresh)).json,
        replacementPackageJson('begin'),
      );
      final evidence = PairMessage(
        '{"full": 9007199254740995, "pending":true}',
      );
      expect(
        (await linked.approvalPackage(saved.attempt, evidence, fresh)).json,
        replacementPackageJson('finalize'),
      );
      await linked.installReplacement(
        PairMessage('{"full": 9007199254740995, "finalized":true}'),
        fresh,
      );
      final cancelled = replacementAlertRow('cancelled');
      for (final bad in [
        '',
        jsonEncode(row),
        jsonEncode({...cancelled, 'binding': 'a' * 64}),
        jsonEncode({...cancelled, 'attempt': 8}),
      ]) {
        await alert.writeAsString(bad);
        await expectLater(
          direct.sendStopReplacement(pending, old),
          throwsFormatException,
        );
      }
      await alert.writeAsString(jsonEncode(cancelled));
      final stopped = await direct.sendStopReplacement(pending, old);
      expect(stopped.phase, ReplacementPhase.cancelled);
      await expectLater(
        direct.sendStopReplacement(stopped, old),
        throwsFormatException,
      );
      await alert.writeAsString(jsonEncode(replacementAlertRow('finalized')));
      await expectLater(
        helper.stopReplacement((await helper.replacementAlert())!),
        throwsFormatException,
      );
      final paths = await File('${temp.path}/temps').readAsLines();
      expect(paths, hasLength(10));
      for (final dir in paths) {
        expect(await Directory(dir).exists(), isFalse);
      }
    },
    skip: !Platform.isLinux,
  );

  final peer = Platform.environment['LALIA_PEER'];
  test(
    'real peer: create, cancel, resume, reapprove, join, reopen and replace the root',
    () async {
      final temp = await Directory.systemTemp.createTemp('lalia-pair-test-');
      addTearDown(() => temp.delete(recursive: true));
      final sockets = <RawDatagramSocket>[];
      Future<String> address() async {
        final socket = await RawDatagramSocket.bind(
          InternetAddress.loopbackIPv4,
          0,
          reuseAddress: false,
        );
        sockets.add(socket);
        return '127.0.0.1:${socket.port}';
      }

      final root = '${temp.path}/root';
      final fresh = '${temp.path}/lalia/default';
      Future<NetworkPairing> restart() async => (await openDefaultNetwork(
        environment: {'LALIA_PEER': peer!, 'XDG_DATA_HOME': temp.path},
      ))!;
      NetworkConnections settings(NetworkPairing pairing) => switch (pairing) {
        NetworkConnections connections => connections,
        _ => fail('Missing connection settings'),
      };
      const relay = 'https://relay.example.org';
      final recovery = await (await _start(peer!, root)).recoveryCode();
      final replacementAddress = await address();
      try {
        final create = await Process.start(peer, [
          root,
          'network',
          'create',
          await address(),
        ]);
        final out = create.stdout.drain<void>();
        final err = create.stderr.drain<void>();
        create.stdin.writeln(recovery.printed);
        await create.stdin.close();
        expect(await create.exitCode, 0);
        await out;
        await err;
        final original = await _start(peer, root);
        final device = await restart();
        expect(device.initial, PairProfile.empty);
        if (device case LocalAddressPicker picker) {
          final local = await picker.localAddress();
          expect(local, startsWith('127.0.0.1:'));
          final port = int.parse(local.split(':').last);
          expect(port, inInclusiveRange(1, 65535));
          sockets.add(
            await RawDatagramSocket.bind(
              InternetAddress.loopbackIPv4,
              port,
              reuseAddress: false,
            ),
          );
        } else {
          fail('Missing desktop port picker');
        }
        final bind = await address();
        final abandoned = await device.request(bind, await original.offer());
        final firstCode = await device.code(await original.reveal(abandoned));
        final wrong =
            (firstCode.startsWith('0') ? '1' : '0') + firstCode.substring(1);
        await expectLater(
          original.approve(abandoned, wrong),
          throwsA(isA<CoreFailure>()),
        );
        await expectLater(
          original.approve(abandoned, firstCode),
          throwsA(isA<CoreFailure>()),
        );
        await original.cancel();
        await device.cancel();
        expect((await _start(peer, root)).initial, PairProfile.installed);
        expect((await _start(peer, fresh)).initial, PairProfile.empty);

        final other = await original.recoveryCode();
        final rejected = throwsA(isA<CoreFailure>());
        await expectLater(original.checkRecovery(other), rejected);
        await original.checkRecovery(recovery);

        final manager = settings(original);
        final initial = await manager.connection();
        expect(initial.mode, ConnectionMode.lalia);
        expect(initial.members, isTrue);
        final only = await manager.setConnection(
          initial,
          ConnectionMode.relayOnly,
          relay,
          members: true,
        );
        expect(only.url, '$relay/');
        expect(only.members, isTrue);
        await expectLater(
          manager.setConnection(
            initial,
            ConnectionMode.direct,
            null,
            members: false,
          ),
          rejected,
        );
        final offer = await original.offer();
        expect(offer.json.contains('relay.example.org'), isFalse);
        final request = await device.request(bind, offer);
        final reveal = await original.reveal(request);
        final resumed = await restart();
        expect((await Directory(fresh).stat()).mode & 0x3f, 0);
        expect(resumed.initial, PairProfile.pending);
        expect((await resumed.pending()).json == request.json, isTrue);
        final owner = await _start(peer, root);
        expect((await owner.offer()).json == offer.json, isTrue);
        expect((await owner.reveal(request)).json == reveal.json, isTrue);
        final code = await resumed.code(reveal);
        await owner.approve(request, code);
        final approval = await owner.approve(request, code);
        expect(approval.json.contains('relay.example.org'), isFalse);
        await resumed.join(approval);
        final paired = await restart();
        expect(paired.initial, PairProfile.installed);
        final freshConnection = await settings(paired).connection();
        final ownerConnection = await settings(owner).connection();
        expect(freshConnection.mode, ConnectionMode.lalia);
        expect(freshConnection.members, isTrue);
        final contacts = await settings(paired).setConnection(
          freshConnection,
          ConnectionMode.lalia,
          null,
          members: false,
        );
        expect(contacts.members, isFalse);
        await settings(
          paired,
        ).setConnection(contacts, ConnectionMode.direct, null, members: false);
        expect(ownerConnection.members, isTrue);
        expect(ownerConnection.mode, ConnectionMode.relayOnly);
        final both = await manager.setConnection(
          only,
          ConnectionMode.automatic,
          relay,
          members: false,
        );
        expect(both.mode, ConnectionMode.automatic);
        expect(both.members, isFalse);
        expect(
          (await settings(await _start(peer, root)).connection()).members,
          isFalse,
        );
        expect(
          (await manager.setConnection(
            both,
            ConnectionMode.direct,
            null,
            members: false,
          )).url,
          isNull,
        );
        await expectLater(paired.checkRecovery(other), rejected);
        await paired.checkRecovery(recovery);
      } finally {
        for (final socket in sockets) {
          socket.close();
        }
      }
      final first = await _open(await _start(peer, root));
      final second = await _open(await restart());
      expect(first.networkId, isNotNull);
      expect(second.networkId, first.networkId);
      expect(second.localEndpoint, isNot(first.localEndpoint));
      expect(second.chats.map((c) => c.id), contains('#general'));
      final normal = await openCore(
        environment: {'LALIA_PEER': peer, 'LALIA_PROFILE': fresh},
      );
      try {
        expect(
          normal,
          isA<SetupCapable>().having((c) => c.setup, 'setup', isNull),
        );
        final reply = normal.snapshots.firstWhere((s) => s.seq == 1);
        normal.send(const Command.snapshot(), 1);
        final snapshot = await reply;
        expect(snapshot.networkId, second.networkId);
        expect(snapshot.localEndpoint, second.localEndpoint);
        final busy = await restart();
        await expectLater(_open(busy), throwsA(isA<ProfileBusy>()));
        await expectLater(
          settings(busy).connection(),
          throwsA(isA<ProfileBusy>()),
        );
        final otherWindow = await openCore(
          environment: {'LALIA_PEER': peer, 'LALIA_PROFILE': fresh},
        );
        try {
          await expectLater(
            otherWindow.snapshots.first,
            throwsA(isA<ProfileBusy>()),
          );
        } finally {
          await otherWindow.close();
        }
      } finally {
        await normal.close();
      }
      final helper = await _start(peer, fresh);
      final replacement = await _start(peer, '${temp.path}/replacement');
      await settings(helper).setConnection(
        await settings(helper).connection(),
        ConnectionMode.relayOnly,
        relay,
        members: true,
      );
      final offer = await helper.recoveryOffer(first.localEndpoint!);
      expect(offer.json.contains('relay.example.org'), isFalse);
      final review = await replacement.reviewRecovery(offer);
      final formatted = PairMessage(
        const JsonEncoder.withIndent('  ').convert(jsonDecode(offer.json)),
      );
      expect(
        (await helper.reviewRecovery(formatted)).comparison,
        review.comparison,
      );
      expect(review.helper, second.localEndpoint);
      expect(review.eligible, {first.localEndpoint, second.localEndpoint});
      final next = await replacement.recoveryCode();
      final reply = await replacement.recover(
        review: review,
        address: replacementAddress,
        survivors: {second.localEndpoint!},
        previous: recovery,
        fresh: next,
      );
      final reopened = await _start(peer, replacement.profile);
      final restoredConnection = await settings(reopened).connection();
      expect(restoredConnection.mode, ConnectionMode.lalia);
      expect(restoredConnection.members, isTrue);
      await settings(reopened).setConnection(
        restoredConnection,
        ConnectionMode.direct,
        null,
        members: false,
      );
      expect(reply.json.contains('relay.example.org'), isFalse);
      final saved = await reopened.savedRecoveryReply();
      expect(saved.message.json, reply.json);
      expect(saved.matches(review), isTrue);
      final checked = await helper.reviewRecoveryReply(saved.message);
      expect(checked.comparison, saved.comparison);
      expect(checked.comparison, isNot(review.comparison));
      expect(checked.matches(review), isTrue);
      await helper.acceptRecovery(checked);
      expect(
        (await settings(helper).connection()).mode,
        ConnectionMode.relayOnly,
      );
      await helper.checkRecovery(next);
      await replacement.checkRecovery(next);
      await expectLater(
        replacement.checkRecovery(recovery),
        throwsA(isA<CoreFailure>()),
      );
      final restored = await _open(replacement);
      expect(restored.networkId, first.networkId);
      expect(restored.localEndpoint, isNot(first.localEndpoint));

      NetworkDevices manager(NetworkPairing pairing) => switch (pairing) {
        NetworkDevices manager => manager,
        _ => fail('The peer must support device review after recovery.'),
      };
      final owner = manager(replacement);
      final active = await owner.devices();
      final paired = await manager(helper).devices();
      expect(active.local, restored.localEndpoint);
      expect(paired.local, second.localEndpoint);
      expect(active.devices, paired.devices);
      expect(
        active.devices.keys,
        unorderedEquals([active.local, paired.local]),
      );
      expect(active.canRevoke, isTrue);
      expect(active.signup, isEmpty);
      expect(paired.canRevoke, isFalse);
      expect(active.revocable, {paired.local});
      await expectLater(
        owner.revokeDevice(active, active.local),
        throwsFormatException,
      );
      await owner.revokeDevice(active, paired.local);
      await expectLater(
        owner.revokeDevice(active, paired.local),
        throwsA(isA<StaleDeviceReview>()),
      );
      expect((await owner.devices()).devices.keys.single, active.local);
      await expectLater(
        reopened.savedRecoveryReply(),
        throwsA(isA<CoreFailure>()),
      );
      await replacement.checkRecovery(next);
    },
    skip: peer == null ? 'LALIA_PEER is not set' : null,
  );
}
